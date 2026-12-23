//! The sync: Messenger's users, into the store. A user is an agent
//! that has Messenger, an agent an account holds with Messenger
//! attached, or an account allowed to use it: see
//! [`civilization::Users`](crate::civilization::Users).
//!
//! The rules:
//!
//! 1. **At most once per [`INTERVAL`], beside the call.** A tool call
//!    starts the sync where the interval has elapsed since the last one
//!    began, and goes on without waiting for it. Nothing is watched or
//!    held open in between.
//! 2. **One at a time.**
//! 3. **The one exception:** a caller with no id. It waits for a sync
//!    under way, and the sync then runs for it, whatever the interval,
//!    at most once per [`FORCED`] for each caller; a caller still
//!    without an id after it is [`Failure::Unlisted`].
//! 7. **A caller's id is remembered** once found, and forgotten when the
//!    user is removed: an id is never given to another.
//! 4. **Every user read is kept**, a new one given a new id. A new
//!    agent's template's digest is the store's where it holds an agent
//!    of the same template; the civilization is asked only for the rest.
//! 5. **A user not read is removed only when a second read, made at
//!    once, does not find it either**, with what goes with it (see
//!    [`store`](crate::store)), and its views. The civilization's three reads
//!    are never one instant, and this keeps a change made between them
//!    from removing a user who has not left. A second read that fails
//!    removes no one. A removed user's id is never given again.
//! 6. **A sync that fails** changes nothing, and the call goes on with
//!    the store as it is.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::shared::Identity;
use sqlx::PgPool;

use crate::caller::{Agent, Held, Who};
use crate::civilization::Users;
use crate::failure::Failure;
use crate::live::Change;
use crate::messenger::State;

/// The least time between two syncs: rule 1.
pub const INTERVAL: Duration = Duration::from_secs(60);

/// The least time between two syncs one caller with no id forces:
/// rule 3.
pub const FORCED: Duration = Duration::from_secs(10);

/// When the last sync began, the turn rule 2 keeps, when each caller
/// last forced one, and the ids rule 7 remembers.
#[derive(Default)]
pub struct Sync {
    last: std::sync::Mutex<Option<Instant>>,
    running: tokio::sync::Mutex<()>,
    forced: std::sync::Mutex<HashMap<Who, Instant>>,
    ids: std::sync::Mutex<HashMap<Who, i32>>,
}

impl Sync {
    /// Whether a sync is due, which it then has begun: rule 1.
    fn due(&self) -> bool {
        let Ok(mut last) = self.last.lock() else { return false };
        if last.is_some_and(|last| last.elapsed() < INTERVAL) {
            return false;
        }
        *last = Some(Instant::now());
        true
    }

    /// The sync, where it is due, started beside the caller: rules 1,
    /// 2 and 6.
    pub fn maybe(&self, state: &Arc<State>, registered: &'static Request) {
        if !self.due() {
            return;
        }
        let state = Arc::clone(state);
        tokio::spawn(async move {
            let _turn = state.sync.running.lock().await;
            if let Err(failure) = sync(&state, registered).await {
                eprintln!("the sync failed: {failure}");
            }
        });
    }

    /// The sync, where it is due, waited for: for what runs beside no
    /// caller, as the notifications do, and needs the users current.
    pub async fn maybe_waited(&self, state: &State, registered: &Request) {
        if !self.due() {
            return;
        }
        let _turn = self.running.lock().await;
        if let Err(failure) = sync(state, registered).await {
            eprintln!("the sync failed: {failure}");
        }
    }

    /// The caller's id, a sync started where it is due: rules 1 to 3,
    /// 6 and 7.
    pub async fn me(&self, state: &Arc<State>, registered: &'static Request, who: &Who) -> Result<i32, Failure> {
        self.maybe(state, registered);
        if let Some(me) = self.known(who) {
            return Ok(me);
        }
        if let Some(me) = id(state, who).await? {
            return Ok(self.remember(who, me));
        }
        // Rule 3.
        {
            let _turn = self.running.lock().await;
            if let Some(me) = id(state, who).await? {
                return Ok(self.remember(who, me));
            }
            if !self.may_force(who) {
                return Err(Failure::Unlisted(Box::new(who.clone())));
            }
            if let Ok(mut last) = self.last.lock() {
                *last = Some(Instant::now());
            }
            sync(state, registered).await?;
        }
        let me = id(state, who).await?.ok_or_else(|| Failure::Unlisted(Box::new(who.clone())))?;
        Ok(self.remember(who, me))
    }

    /// Rule 7: the caller's id, where it is remembered.
    fn known(&self, who: &Who) -> Option<i32> {
        self.ids.lock().ok().and_then(|ids| ids.get(who).copied())
    }

    /// Rule 7: the caller's id, remembered.
    fn remember(&self, who: &Who, me: i32) -> i32 {
        if let Ok(mut ids) = self.ids.lock() {
            ids.insert(who.clone(), me);
        }
        me
    }

    /// Rule 7: the removed users' ids, forgotten.
    pub fn forget(&self, removed: &[i32]) {
        if let Ok(mut ids) = self.ids.lock() {
            ids.retain(|_, id| !removed.contains(id));
        }
    }

    /// Whether the caller may force a sync now, which it then has:
    /// rule 3's floor.
    fn may_force(&self, who: &Who) -> bool {
        let Ok(mut forced) = self.forced.lock() else { return false };
        forced.retain(|_, at| at.elapsed() < FORCED);
        if forced.contains_key(who) {
            return false;
        }
        forced.insert(who.clone(), Instant::now());
        true
    }
}

/// The user's id, where the store has it.
async fn id(state: &State, who: &Who) -> Result<Option<i32>, Failure> {
    let pool = state.store.pool(&state.client).await?;
    Ok(match who {
        Who::Agent(agent) => {
            sqlx::query_scalar("SELECT id FROM messenger.users WHERE kind = 'agent' AND template = $1 AND agent_index = $2")
                .bind(&agent.template)
                .bind(agent.index)
                .fetch_optional(pool)
                .await?
        }
        Who::AccountAgent(held) => {
            sqlx::query_scalar(
                "SELECT id FROM messenger.users WHERE kind = 'account_agent' AND issuer = $1 AND subject = $2 AND civilization_issuer = $3 AND civilization_subject = $4 AND template = $5 AND agent_index = $6",
            )
            .bind(&held.account.issuer)
            .bind(&held.account.subject)
            .bind(&held.agent.civilization_issuer)
            .bind(&held.agent.civilization_subject)
            .bind(&held.agent.template)
            .bind(held.agent.index as i64)
            .fetch_optional(pool)
            .await?
        }
        Who::Account(identity) => {
            sqlx::query_scalar("SELECT id FROM messenger.users WHERE kind = 'account' AND issuer = $1 AND subject = $2")
                .bind(&identity.issuer)
                .bind(&identity.subject)
                .fetch_optional(pool)
                .await?
        }
    })
}

/// A row of `messenger.users`, as [`stored`] reads it.
type Row = (i32, String, Option<String>, Option<i64>, Option<String>, Option<String>, Option<String>, Option<String>);

/// Every user the store holds, by id.
async fn stored(pool: &PgPool) -> Result<Vec<(i32, Who)>, Failure> {
    let rows: Vec<Row> = sqlx::query_as("SELECT id, kind, template, agent_index, issuer, subject, civilization_issuer, civilization_subject FROM messenger.users").fetch_all(pool).await?;
    rows.into_iter()
        .map(|(id, kind, template, index, issuer, subject, civilization_issuer, civilization_subject)| match (kind.as_str(), template, index, issuer, subject, civilization_issuer, civilization_subject) {
            ("agent", Some(template), Some(index), None, None, None, None) => Ok((id, Who::Agent(Agent { template, index }))),
            ("account_agent", Some(template), Some(index), Some(issuer), Some(subject), Some(civilization_issuer), Some(civilization_subject)) => Ok((
                id,
                Who::AccountAgent(Held { account: Identity { issuer, subject }, agent: diverge_sdk::shared::mcp::attestation::AccountAgent { civilization_issuer, civilization_subject, template, index: index as u64 } }),
            )),
            ("account", None, None, Some(issuer), Some(subject), None, None) => Ok((id, Who::Account(Identity { issuer, subject }))),
            _ => Err(Failure::Store(format!("the user {id} is of no kind Messenger knows"))),
        })
        .collect()
}

/// The ids of the stored users the read did not find.
fn missing(stored: &[(i32, Who)], read: &Users) -> BTreeSet<i32> {
    stored
        .iter()
        .filter(|(_, who)| match who {
            Who::Agent(agent) => !read.agents.contains(agent),
            Who::AccountAgent(held) => !read.account_agents.contains(held),
            Who::Account(identity) => !read.accounts.contains(identity),
        })
        .map(|(id, _)| *id)
        .collect()
}

/// Rule 5: those the first read did not find that the second did not
/// find either; no one where the second failed.
fn confirmed(first: BTreeSet<i32>, second: Option<BTreeSet<i32>>) -> BTreeSet<i32> {
    match second {
        Some(second) => first.intersection(&second).copied().collect(),
        None => BTreeSet::new(),
    }
}

/// The agents, the accounts' agents and the accounts read that the
/// store does not hold.
fn new(stored: &[(i32, Who)], read: &Users) -> (Vec<Agent>, Vec<Held>, Vec<Identity>) {
    let kept: BTreeSet<&Who> = stored.iter().map(|(_, who)| who).collect();
    let agents = read.agents.iter().filter(|agent| !kept.contains(&Who::Agent((*agent).clone()))).cloned().collect();
    let held = read.account_agents.iter().filter(|held| !kept.contains(&Who::AccountAgent((*held).clone()))).cloned().collect();
    let accounts = read.accounts.iter().filter(|identity| !kept.contains(&Who::Account((*identity).clone()))).cloned().collect();
    (agents, held, accounts)
}

/// The digest of each new agent's template: the store's, where it
/// holds an agent of that template, and the civilization's for the rest.
/// The digest is information, not identity: an agent is its template
/// and index. A new agent whose template has no digest is left out.
async fn digests(state: &State, pool: &PgPool, new: Vec<Agent>) -> Result<Vec<(Agent, String)>, Failure> {
    if new.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: Vec<&str> = new.iter().map(|agent| agent.template.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
    let mut digests: HashMap<String, String> =
        sqlx::query_as("SELECT DISTINCT ON (template) template, digest FROM messenger.users WHERE kind = 'agent' AND template = ANY($1)").bind(&wanted).fetch_all(pool).await?.into_iter().collect();
    let missing: BTreeSet<String> = wanted.iter().filter(|template| !digests.contains_key(**template)).map(|template| template.to_string()).collect();
    digests.extend(state.civilization.digests(&state.client, missing).await?);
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

/// Rules 4 and 5, the store written in one transaction.
async fn sync(state: &State, registered: &Request) -> Result<(), Failure> {
    let read = state.civilization.users(&state.client, registered).await?;
    let pool = state.store.pool(&state.client).await?;
    let stored = stored(pool).await?;
    // Rule 5.
    let mut removed = missing(&stored, &read);
    if !removed.is_empty() {
        let second = match state.civilization.users(&state.client, registered).await {
            Ok(again) => Some(missing(&stored, &again)),
            Err(failure) => {
                eprintln!("the second read failed, and no one is removed this time: {failure}");
                None
            }
        };
        removed = confirmed(removed, second);
    }
    // Rule 4.
    let (agents, held, accounts) = new(&stored, &read);
    let agents = digests(state, pool, agents).await?;
    let templates: Vec<&str> = agents.iter().map(|(agent, _)| agent.template.as_str()).collect();
    let indices: Vec<i64> = agents.iter().map(|(agent, _)| agent.index).collect();
    let digests: Vec<&str> = agents.iter().map(|(_, digest)| digest.as_str()).collect();
    let issuers: Vec<&str> = accounts.iter().map(|identity| identity.issuer.as_str()).collect();
    let subjects: Vec<&str> = accounts.iter().map(|identity| identity.subject.as_str()).collect();
    let removed: Vec<i32> = removed.into_iter().collect();
    let mut transaction = pool.begin().await?;
    // Only the new are inserted, so that no sync draws an id for a user
    // that has one: an id drawn is never given again. A template's
    // digest never changes, since its id is its hash.
    if !agents.is_empty() {
        sqlx::query(
            "INSERT INTO messenger.users (kind, template, agent_index, digest) \
             SELECT 'agent', l.template, l.agent_index, l.digest FROM UNNEST($1::text[], $2::bigint[], $3::text[]) AS l (template, agent_index, digest) \
             WHERE NOT EXISTS (SELECT 1 FROM messenger.users u WHERE u.kind = 'agent' AND u.template = l.template AND u.agent_index = l.agent_index) \
             ON CONFLICT (template, agent_index) WHERE kind = 'agent' DO NOTHING",
        )
        .bind(&templates)
        .bind(&indices)
        .bind(&digests)
        .execute(&mut *transaction)
        .await?;
    }
    // An account's agent has no digest: this civilization knows nothing of it
    // but the four members its account states.
    if !held.is_empty() {
        let column = |read: fn(&Held) -> String| held.iter().map(read).collect::<Vec<String>>();
        let indices: Vec<i64> = held.iter().map(|held| held.agent.index as i64).collect();
        sqlx::query(
            "INSERT INTO messenger.users (kind, issuer, subject, civilization_issuer, civilization_subject, template, agent_index) \
             SELECT 'account_agent', l.issuer, l.subject, l.civilization_issuer, l.civilization_subject, l.template, l.agent_index \
             FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::bigint[]) AS l (issuer, subject, civilization_issuer, civilization_subject, template, agent_index) \
             WHERE NOT EXISTS (SELECT 1 FROM messenger.users u WHERE u.kind = 'account_agent' AND u.issuer = l.issuer AND u.subject = l.subject \
                 AND u.civilization_issuer = l.civilization_issuer AND u.civilization_subject = l.civilization_subject AND u.template = l.template AND u.agent_index = l.agent_index) \
             ON CONFLICT (issuer, subject, civilization_issuer, civilization_subject, template, agent_index) WHERE kind = 'account_agent' DO NOTHING",
        )
        .bind(column(|held| held.account.issuer.clone()))
        .bind(column(|held| held.account.subject.clone()))
        .bind(column(|held| held.agent.civilization_issuer.clone()))
        .bind(column(|held| held.agent.civilization_subject.clone()))
        .bind(column(|held| held.agent.template.clone()))
        .bind(&indices)
        .execute(&mut *transaction)
        .await?;
    }
    if !accounts.is_empty() {
        sqlx::query(
            "INSERT INTO messenger.users (kind, issuer, subject) \
             SELECT 'account', l.issuer, l.subject FROM UNNEST($1::text[], $2::text[]) AS l (issuer, subject) \
             WHERE NOT EXISTS (SELECT 1 FROM messenger.users u WHERE u.kind = 'account' AND u.issuer = l.issuer AND u.subject = l.subject) \
             ON CONFLICT (issuer, subject) WHERE kind = 'account' DO NOTHING",
        )
        .bind(&issuers)
        .bind(&subjects)
        .execute(&mut *transaction)
        .await?;
    }
    if !removed.is_empty() {
        let removed: Vec<i32> = sqlx::query_scalar("DELETE FROM messenger.users WHERE id = ANY($1) RETURNING id").bind(&removed).fetch_all(&mut *transaction).await?;
        for &id in &removed {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA IF EXISTS u{id} CASCADE"))).execute(&mut *transaction).await?;
            state.readers.forget(id);
        }
        state.sync.forget(&removed);
        state.asks.forget(&removed).await;
    }
    transaction.commit().await?;
    if !agents.is_empty() || !held.is_empty() || !accounts.is_empty() || !removed.is_empty() {
        state.live.tell(Change::Users);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(index: i64) -> Agent {
        Agent { template: "t".to_string(), index }
    }

    fn account(subject: &str) -> Identity {
        Identity { issuer: "https://identity.diverge.network".to_string(), subject: subject.to_string() }
    }

    fn held(index: u64) -> Held {
        Held {
            account: account("ronald.civilization-b"),
            agent: diverge_sdk::shared::mcp::attestation::AccountAgent { civilization_issuer: "https://identity.diverge.network".to_string(), civilization_subject: "ronald.civilization-b".to_string(), template: "t".to_string(), index },
        }
    }

    fn read(agents: &[i64], accounts: &[&str]) -> Users {
        read_held(agents, &[], accounts)
    }

    fn read_held(agents: &[i64], held_ones: &[u64], accounts: &[&str]) -> Users {
        Users { agents: agents.iter().map(|index| agent(*index)).collect(), account_agents: held_ones.iter().map(|index| held(*index)).collect(), accounts: accounts.iter().map(|subject| account(subject)).collect() }
    }

    fn stored() -> Vec<(i32, Who)> {
        vec![(1, Who::Agent(agent(0))), (2, Who::Agent(agent(1))), (3, Who::Account(account("ronald.a"))), (4, Who::Account(account("ronald.b"))), (5, Who::AccountAgent(held(0)))]
    }

    #[test]
    fn the_new_are_those_the_store_lacks() {
        let (agents, held_ones, accounts) = new(&stored(), &read_held(&[0, 1, 2], &[0, 1], &["ronald.a", "ronald.c"]));
        assert_eq!(agents, vec![agent(2)]);
        assert_eq!(held_ones, vec![held(1)]);
        assert_eq!(accounts, vec![account("ronald.c")]);
    }

    #[test]
    fn the_missing_are_those_not_read_of_any_kind() {
        assert_eq!(missing(&stored(), &read_held(&[0], &[0], &["ronald.b"])), BTreeSet::from([2, 3]));
        assert_eq!(missing(&stored(), &read_held(&[0, 1], &[0], &["ronald.a", "ronald.b"])), BTreeSet::new());
        // An account's agent detached is missing, whatever its account is.
        assert_eq!(missing(&stored(), &read(&[0, 1], &["ronald.a", "ronald.b", "ronald.civilization-b"])), BTreeSet::from([5]));
    }

    #[test]
    fn an_empty_read_misses_everyone() {
        assert_eq!(missing(&stored(), &read(&[], &[])), BTreeSet::from([1, 2, 3, 4, 5]));
    }

    #[test]
    fn removed_only_when_the_second_read_agrees() {
        let first = missing(&stored(), &read_held(&[0], &[0], &["ronald.b"]));
        let second = missing(&stored(), &read_held(&[0, 1], &[0], &["ronald.b"]));
        assert_eq!(confirmed(first, Some(second)), BTreeSet::from([3]));
    }

    #[test]
    fn a_failed_second_read_removes_no_one() {
        assert_eq!(confirmed(BTreeSet::from([1, 2]), None), BTreeSet::new());
    }

    #[test]
    fn a_caller_forces_a_sync_at_most_once_per_floor() {
        let sync = Sync::default();
        let a = Who::Account(account("ronald.a"));
        let b = Who::Account(account("ronald.b"));
        assert!(sync.may_force(&a));
        assert!(!sync.may_force(&a));
        assert!(sync.may_force(&b));
    }
}
