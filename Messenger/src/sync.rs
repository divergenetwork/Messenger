//! The sync: the agents attached to Messenger, into the store.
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
//!    calls is attached.
//! 4. **Every agent listed is kept**, a new one given a new id.
//! 5. **Every agent not listed is removed**, with what goes with it
//!    (see [`store`](crate::store)), and its views. Its id is never
//!    given again. An empty list removes nothing.
//! 6. **A sync that fails** changes nothing, and the call goes on with
//!    the store as it is.

use std::time::{Duration, Instant};

use diverge_sdk::container_proxy::inside::register::request::Request;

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
    /// The caller's id, the sync run first where it is due: rules 1
    /// to 3, and 6.
    pub async fn me(&self, state: &State, registered: &Request, agent: &Agent) -> Result<i32, Failure> {
        {
            let mut last = self.last.lock().await;
            if last.is_none_or(|last| last.elapsed() >= INTERVAL) {
                *last = Some(Instant::now());
                if let Err(failure) = sync(state, registered).await {
                    eprintln!("the sync failed: {failure}");
                }
            }
        }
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
    Ok(sqlx::query_scalar("SELECT id FROM messenger.agents WHERE template = $1 AND agent_index = $2").bind(&agent.template).bind(agent.index).fetch_optional(pool).await?)
}

/// Rules 4 and 5, in one transaction.
async fn sync(state: &State, registered: &Request) -> Result<(), Failure> {
    let attached = state.daemon.attached(&state.client, registered).await?;
    let pool = state.store.pool(&state.client).await?;
    let templates: Vec<&str> = attached.iter().map(|attached| attached.agent.template.as_str()).collect();
    let indices: Vec<i64> = attached.iter().map(|attached| attached.agent.index).collect();
    let digests: Vec<&str> = attached.iter().map(|attached| attached.digest.as_str()).collect();
    let mut transaction = pool.begin().await?;
    // Rule 4. Only the new are inserted, so that no sync draws an id
    // for an agent that has one: an id drawn is never given again. A
    // template's digest never changes, since its id is its hash.
    sqlx::query(
        "INSERT INTO messenger.agents (template, agent_index, digest) \
         SELECT l.template, l.agent_index, l.digest FROM UNNEST($1::text[], $2::bigint[], $3::text[]) AS l (template, agent_index, digest) \
         WHERE NOT EXISTS (SELECT 1 FROM messenger.agents a WHERE a.template = l.template AND a.agent_index = l.agent_index) \
         ON CONFLICT (template, agent_index) DO NOTHING",
    )
    .bind(&templates)
    .bind(&indices)
    .bind(&digests)
    .execute(&mut *transaction)
    .await?;
    // Rule 5.
    if !attached.is_empty() {
        let removed: Vec<i32> = sqlx::query_scalar(
            "DELETE FROM messenger.agents a \
             WHERE NOT EXISTS (SELECT 1 FROM UNNEST($1::text[], $2::bigint[]) AS l (template, agent_index) WHERE l.template = a.template AND l.agent_index = a.agent_index) \
             RETURNING a.id",
        )
        .bind(&templates)
        .bind(&indices)
        .fetch_all(&mut *transaction)
        .await?;
        for id in removed {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA IF EXISTS a{id} CASCADE"))).execute(&mut *transaction).await?;
        }
    }
    transaction.commit().await?;
    Ok(())
}
