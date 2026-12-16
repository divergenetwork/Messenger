//! The sync: the agents that have Messenger, into the store.
//!
//! The rules:
//!
//! 1. **At most once per [`INTERVAL`].** Every tool call runs the sync
//!    first where the interval has elapsed since the last one began.
//!    Nothing is watched or held open in between.
//! 2. **One at a time.** A call that finds a sync running waits for it.
//! 3. **The one exception:** a caller with no id. The sync runs then,
//!    whatever the interval; a caller still without an id after it is
//!    [`Failure::Unlisted`], which cannot happen, since an agent that
//!    calls has it.
//! 4. **Every agent listed is kept**, a new one given a new id. Its
//!    template's digest is the store's where it holds an agent of the
//!    same template; the daemon is asked only for the rest, so a sync
//!    that finds no new agent asks it for nothing but the list.
//! 5. **Every agent not listed is removed**, with what goes with it
//!    (see [`store`](crate::store)), and its views. Its id is never
//!    given again. An empty list removes nothing.
//! 6. **A sync that fails** changes nothing, and the call goes on with
//!    the store as it is.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use diverge_sdk::container_proxy::inside::register::request::Request;
use sqlx::PgPool;

use crate::caller::Agent;
use crate::failure::Failure;
use crate::messenger::State;

/// The least time between two syncs: rule 1.
pub const INTERVAL: Duration = Duration::from_secs(60);

/// When the last sync began, behind rule 2's turn.
#[derive(Default)]
pub struct Sync {
    last: tokio::sync::Mutex<Option<Instant>>,
}

impl Sync {
    /// The sync, where it is due: rules 1, 2 and 6.
    pub async fn maybe(&self, state: &State, registered: &Request) {
        let mut last = self.last.lock().await;
        if last.is_none_or(|last| last.elapsed() >= INTERVAL) {
            *last = Some(Instant::now());
            if let Err(failure) = sync(state, registered).await {
                eprintln!("the sync failed: {failure}");
            }
        }
    }

    /// The caller's id, the sync run first where it is due: rules 1
    /// to 3, and 6.
    pub async fn me(&self, state: &State, registered: &Request, agent: &Agent) -> Result<i32, Failure> {
        self.maybe(state, registered).await;
        if let Some(me) = id(state, agent).await? {
            return Ok(me);
        }
        // Rule 3.
        {
            let mut last = self.last.lock().await;
            if let Some(me) = id(state, agent).await? {
                return Ok(me);
            }
            *last = Some(Instant::now());
            sync(state, registered).await?;
        }
        id(state, agent).await?.ok_or(Failure::Unlisted)
    }
}

/// The agent's id, where the store has it.
async fn id(state: &State, agent: &Agent) -> Result<Option<i32>, Failure> {
    let pool = state.store.pool(&state.client).await?;
    Ok(sqlx::query_scalar("SELECT id FROM messenger.users WHERE kind = 'agent' AND template = $1 AND agent_index = $2").bind(&agent.template).bind(agent.index).fetch_optional(pool).await?)
}

/// The digest of each new agent's template: the store's, where it
/// holds an agent of that template, and the daemon's for the rest.
/// The digest is information, not identity: an agent is its template
/// and index. A new agent whose template has no digest is left out.
async fn digests(state: &State, pool: &PgPool, attached: Vec<Agent>) -> Result<Vec<(Agent, String)>, Failure> {
    let templates: Vec<&str> = attached.iter().map(|agent| agent.template.as_str()).collect();
    let indices: Vec<i64> = attached.iter().map(|agent| agent.index).collect();
    let known: HashSet<(String, i64)> = sqlx::query_as(
        "SELECT a.template, a.agent_index FROM messenger.users a JOIN UNNEST($1::text[], $2::bigint[]) AS l (template, agent_index) USING (template, agent_index) WHERE a.kind = 'agent'",
    )
    .bind(&templates)
    .bind(&indices)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    let new: Vec<Agent> = attached.into_iter().filter(|agent| !known.contains(&(agent.template.clone(), agent.index))).collect();
    if new.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: Vec<&str> = new.iter().map(|agent| agent.template.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
    let mut digests: HashMap<String, String> = sqlx::query_as("SELECT DISTINCT ON (template) template, digest FROM messenger.users WHERE kind = 'agent' AND template = ANY($1)").bind(&wanted).fetch_all(pool).await?.into_iter().collect();
    let missing: BTreeSet<String> = wanted.iter().filter(|template| !digests.contains_key(**template)).map(|template| template.to_string()).collect();
    digests.extend(state.daemon.digests(&state.client, missing).await?);
    Ok(new
        .into_iter()
        .filter_map(|agent| match digests.get(&agent.template) {
            Some(digest) => Some((agent.clone(), digest.clone())),
            None => {
                eprintln!("the agent template {} is not shown to Messenger: its agent {} is left out", agent.template, agent.index);
                None
            }
        })
        .collect())
}

/// Rules 4 and 5, in one transaction.
async fn sync(state: &State, registered: &Request) -> Result<(), Failure> {
    let attached = state.daemon.attached(&state.client, registered).await?;
    let pool = state.store.pool(&state.client).await?;
    let listed_templates: Vec<String> = attached.iter().map(|agent| agent.template.clone()).collect();
    let listed_indices: Vec<i64> = attached.iter().map(|agent| agent.index).collect();
    let listed = !attached.is_empty();
    let new = digests(state, pool, attached).await?;
    let templates: Vec<&str> = new.iter().map(|(agent, _)| agent.template.as_str()).collect();
    let indices: Vec<i64> = new.iter().map(|(agent, _)| agent.index).collect();
    let digests: Vec<&str> = new.iter().map(|(_, digest)| digest.as_str()).collect();
    let mut transaction = pool.begin().await?;
    // Rule 4. Only the new are inserted, so that no sync draws an id
    // for an agent that has one: an id drawn is never given again. A
    // template's digest never changes, since its id is its hash.
    if !new.is_empty() {
        sqlx::query(
            "INSERT INTO messenger.users (kind, template, agent_index, digest) \
             SELECT 'agent', l.template, l.agent_index, l.digest FROM UNNEST($1::text[], $2::bigint[], $3::text[]) AS l (template, agent_index, digest) \
             WHERE NOT EXISTS (SELECT 1 FROM messenger.users a WHERE a.kind = 'agent' AND a.template = l.template AND a.agent_index = l.agent_index) \
             ON CONFLICT (template, agent_index) WHERE kind = 'agent' DO NOTHING",
        )
        .bind(&templates)
        .bind(&indices)
        .bind(&digests)
        .execute(&mut *transaction)
        .await?;
    }
    // Rule 5.
    if listed {
        let removed: Vec<i32> = sqlx::query_scalar(
            "DELETE FROM messenger.users a \
             WHERE a.kind = 'agent' AND NOT EXISTS (SELECT 1 FROM UNNEST($1::text[], $2::bigint[]) AS l (template, agent_index) WHERE l.template = a.template AND l.agent_index = a.agent_index) \
             RETURNING a.id",
        )
        .bind(&listed_templates)
        .bind(&listed_indices)
        .fetch_all(&mut *transaction)
        .await?;
        for id in removed {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA IF EXISTS u{id} CASCADE"))).execute(&mut *transaction).await?;
        }
    }
    transaction.commit().await?;
    Ok(())
}
