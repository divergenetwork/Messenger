//! The backing store: the template compartment, as its owner.
//!
//! Every agent's tables are views of these, made per agent by
//! [`views`](crate::views). The store is the schema `messenger`, which
//! no agent's role may use.
//!
//! - `agents`: one row per agent that has Messenger. An id is never given twice:
//!   a removed agent's id stays reserved.
//! - `groups`, and `members`, a row per member of each.
//! - `messages`: a direct message by its two agents, `low` < `high`; a
//!   group message by its group. `number` counts each conversation's
//!   messages from 0. The sender is no key, and outlives its agent.
//! - `reads`: how far each agent has read each conversation, by the
//!   conversation's other agent or its group.
//! - `notified`: when the last notification delivered to each agent
//!   counted its unread messages. It is the clock of
//!   [`notify`](crate::notify), and what it reads again after a
//!   restart.
//!
//! Removing an agent removes, by cascade, its memberships, the groups
//! it owns with their messages, and its direct conversations; the
//! messages it sent in other groups stay.

use std::time::Duration;

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::container_proxy::inside::Scope;
use sqlx::{AssertSqlSafe, PgPool};
use sqlx::postgres::PgPoolOptions;
use tokio::sync::OnceCell;

use crate::failure::Failure;

/// The statements that make the store, each stating what is to be
/// whatever was there.
const DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS messenger;

CREATE TABLE IF NOT EXISTS messenger.agents (
    id          INTEGER     GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    template    TEXT        NOT NULL,
    agent_index BIGINT      NOT NULL,
    digest      TEXT        NOT NULL,
    name        TEXT,
    bio         TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    views       INTEGER     NOT NULL DEFAULT 0,
    UNIQUE (template, agent_index)
);

CREATE TABLE IF NOT EXISTS messenger.groups (
    id         INTEGER     GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner      INTEGER     NOT NULL REFERENCES messenger.agents (id) ON DELETE CASCADE,
    name       TEXT        NOT NULL,
    bio        TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (owner, name)
);

CREATE TABLE IF NOT EXISTS messenger.members (
    group_id INTEGER NOT NULL REFERENCES messenger.groups (id) ON DELETE CASCADE,
    agent_id INTEGER NOT NULL REFERENCES messenger.agents (id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, agent_id)
);
CREATE INDEX IF NOT EXISTS members_agent ON messenger.members (agent_id, group_id);

CREATE TABLE IF NOT EXISTS messenger.messages (
    low        INTEGER     REFERENCES messenger.agents (id) ON DELETE CASCADE,
    high       INTEGER     REFERENCES messenger.agents (id) ON DELETE CASCADE,
    group_id   INTEGER     REFERENCES messenger.groups (id) ON DELETE CASCADE,
    number     INTEGER     NOT NULL,
    sender     INTEGER     NOT NULL,
    replied_to INTEGER,
    content    TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK ((group_id IS NULL) = (low IS NOT NULL AND high IS NOT NULL)),
    CHECK (group_id IS NOT NULL OR low < high),
    CONSTRAINT messages_key UNIQUE NULLS NOT DISTINCT (low, high, group_id, number)
);
CREATE INDEX IF NOT EXISTS messages_high ON messenger.messages (high, low, number) WHERE group_id IS NULL;
CREATE INDEX IF NOT EXISTS messages_group ON messenger.messages (group_id, number) WHERE group_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS messenger.reads (
    reader   INTEGER NOT NULL REFERENCES messenger.agents (id) ON DELETE CASCADE,
    agent_id INTEGER REFERENCES messenger.agents (id) ON DELETE CASCADE,
    group_id INTEGER REFERENCES messenger.groups (id) ON DELETE CASCADE,
    through  INTEGER NOT NULL,
    CHECK ((agent_id IS NULL) <> (group_id IS NULL)),
    CONSTRAINT reads_key UNIQUE NULLS NOT DISTINCT (reader, agent_id, group_id)
);

CREATE TABLE IF NOT EXISTS messenger.notified (
    agent_id INTEGER     PRIMARY KEY REFERENCES messenger.agents (id) ON DELETE CASCADE,
    counted  TIMESTAMPTZ NOT NULL
);
"#;

/// The unread messages of the agent `agent` names, a column or a
/// parameter: sent by another, in its direct conversations or its
/// groups, past how far it has read. Their `created_at`.
fn unread(agent: &str) -> String {
    format!(
        "SELECT x.created_at FROM messenger.messages x \
         LEFT JOIN messenger.reads r ON r.reader = {agent} AND ( \
             (x.group_id IS NULL AND r.group_id IS NULL AND r.agent_id = CASE WHEN x.low = {agent} THEN x.high ELSE x.low END) \
             OR (x.group_id IS NOT NULL AND r.agent_id IS NULL AND r.group_id = x.group_id)) \
         WHERE x.sender <> {agent} \
           AND x.number > COALESCE(r.through, -1) \
           AND ((x.group_id IS NULL AND (x.low = {agent} OR x.high = {agent})) \
                OR x.group_id IN (SELECT group_id FROM messenger.members WHERE agent_id = {agent}))"
    )
}

/// What an agent is owed, as [`pending`] reads it.
#[derive(Debug, Clone)]
pub struct Pending {
    /// Its template.
    pub template: String,
    /// Its index.
    pub index: i64,
    /// How many messages it has unread.
    pub unread: i64,
    /// Whether any of them was created after the last notification
    /// delivered to it counted, or any at all where none was.
    pub new: bool,
    /// How long until an interval has passed since that notification
    /// counted, in seconds; 0 where it has, or where there was none.
    pub wait: f64,
    /// When this was counted, as the database writes the time: what a
    /// notification delivered now records with [`notified`].
    pub now: String,
}

/// What the agent is owed, or `None` where it is gone.
pub async fn pending(pool: &PgPool, agent: i32, interval: Duration) -> Result<Option<Pending>, Failure> {
    let statement = format!(
        "WITH unread AS ({}) \
         SELECT a.template, a.agent_index, \
                (SELECT COUNT(*) FROM unread) AS unread, \
                EXISTS (SELECT 1 FROM unread WHERE created_at > COALESCE(n.counted, '-infinity')) AS new, \
                COALESCE(GREATEST(EXTRACT(EPOCH FROM (n.counted + make_interval(secs => $2) - clock_timestamp())), 0), 0)::float8 AS wait, \
                clock_timestamp()::text AS now \
         FROM messenger.agents a LEFT JOIN messenger.notified n ON n.agent_id = a.id \
         WHERE a.id = $1",
        unread("$1")
    );
    let row: Option<(String, i64, i64, bool, f64, String)> = sqlx::query_as(AssertSqlSafe(statement)).bind(agent).bind(interval.as_secs_f64()).fetch_optional(pool).await?;
    Ok(row.map(|(template, index, unread, new, wait, now)| Pending { template, index, unread, new, wait, now }))
}

/// Every agent owed a notification: one with an unread message created
/// after its last delivered notification counted.
pub async fn owed(pool: &PgPool) -> Result<Vec<i32>, Failure> {
    let statement = format!(
        "SELECT a.id FROM messenger.agents a LEFT JOIN messenger.notified n ON n.agent_id = a.id \
         WHERE EXISTS (SELECT 1 FROM ({}) AS u WHERE u.created_at > COALESCE(n.counted, '-infinity'))",
        unread("a.id")
    );
    Ok(sqlx::query_scalar(AssertSqlSafe(statement)).fetch_all(pool).await?)
}

/// Record a notification delivered: it counted the agent's unread
/// messages at `counted`.
pub async fn notified(pool: &PgPool, agent: i32, counted: &str) -> Result<(), Failure> {
    sqlx::query(
        "INSERT INTO messenger.notified (agent_id, counted) VALUES ($1, $2::timestamptz) \
         ON CONFLICT (agent_id) DO UPDATE SET counted = GREATEST(notified.counted, EXCLUDED.counted)",
    )
    .bind(agent)
    .bind(counted)
    .execute(pool)
    .await?;
    Ok(())
}

/// The pool, made and the store with it on first use.
#[derive(Default)]
pub struct Store {
    pool: OnceCell<PgPool>,
}

impl Store {
    /// The pool, as the compartment's owner.
    pub async fn pool(&self, client: &Client) -> Result<&PgPool, Failure> {
        self.pool
            .get_or_try_init(|| async {
                let pool = PgPoolOptions::new().max_connections(8).connect(&client.postgres_url(Scope::Template)).await?;
                sqlx::raw_sql(DDL).execute(&pool).await?;
                Ok::<_, sqlx::Error>(pool)
            })
            .await
            .map_err(Failure::from)
    }
}
