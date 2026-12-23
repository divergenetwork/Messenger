//! The backing store: the template compartment, as its owner.
//!
//! Every user's tables are views of these, made per user by
//! [`views`](crate::views). The store is the schema `messenger`, which
//! no user's role may use.
//!
//! - `users`: one row per user, of one of three kinds. An `agent` is
//!   one that has Messenger, by its template and index, with its
//!   image's digest. An `account_agent` is one an account holds with
//!   Messenger attached, by the account's identity, and the identity of
//!   the agent's civilization and its template and index there: the account's
//!   word, with no digest. An `account` is one allowed to use
//!   Messenger, by its identity. An id is never given twice: a removed
//!   user's id stays reserved.
//! - `groups`, and `members`, a row per member of each.
//! - `messages`: a direct message by its two users, `low` < `high`; a
//!   group message by its group. `number` counts each conversation's
//!   messages from 0. The sender is no key, and outlives its user.
//! - `reads`: how far each user has read each conversation, by the
//!   conversation's other user or its group.
//! - `notified`: when the last notification delivered to each agent
//!   counted its unread messages. It is the clock of
//!   [`notify`](crate::notify), and what it reads again after a
//!   restart. Only agents are notified, an account's agents among
//!   them.
//! - `asked`: the accounts a request stands for, each with the preview
//!   it shows: what [`asks`](crate::asks) makes again after a restart.
//!
//! Removing a user removes, by cascade, its memberships, the groups it
//! owns with their messages, and its direct conversations; the messages
//! it sent in other groups stay.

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

CREATE TABLE IF NOT EXISTS messenger.users (
    id          INTEGER     GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind        TEXT        NOT NULL CHECK (kind IN ('agent', 'account_agent', 'account')),
    template    TEXT,
    agent_index BIGINT,
    digest      TEXT,
    issuer      TEXT,
    subject     TEXT,
    civilization_issuer  TEXT,
    civilization_subject TEXT,
    name        TEXT,
    bio         TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    views       INTEGER     NOT NULL DEFAULT 0,
    CONSTRAINT users_agent_columns CHECK (kind <> 'agent' OR (
        template IS NOT NULL AND agent_index IS NOT NULL AND digest IS NOT NULL AND issuer IS NULL AND subject IS NULL
        AND civilization_issuer IS NULL AND civilization_subject IS NULL)),
    CONSTRAINT users_account_agent_columns CHECK (kind <> 'account_agent' OR (
        template IS NOT NULL AND agent_index IS NOT NULL AND digest IS NULL AND issuer IS NOT NULL AND subject IS NOT NULL
        AND civilization_issuer IS NOT NULL AND civilization_subject IS NOT NULL)),
    CONSTRAINT users_account_columns CHECK (kind <> 'account' OR (
        issuer IS NOT NULL AND subject IS NOT NULL AND template IS NULL AND agent_index IS NULL AND digest IS NULL
        AND civilization_issuer IS NULL AND civilization_subject IS NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS users_agent ON messenger.users (template, agent_index) WHERE kind = 'agent';
CREATE UNIQUE INDEX IF NOT EXISTS users_account_agent ON messenger.users (issuer, subject, civilization_issuer, civilization_subject, template, agent_index) WHERE kind = 'account_agent';
CREATE UNIQUE INDEX IF NOT EXISTS users_account ON messenger.users (issuer, subject) WHERE kind = 'account';

CREATE TABLE IF NOT EXISTS messenger.groups (
    id         INTEGER     GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner      INTEGER     NOT NULL REFERENCES messenger.users (id) ON DELETE CASCADE,
    name       TEXT        NOT NULL,
    bio        TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (owner, name)
);

CREATE TABLE IF NOT EXISTS messenger.members (
    group_id INTEGER NOT NULL REFERENCES messenger.groups (id) ON DELETE CASCADE,
    user_id  INTEGER NOT NULL REFERENCES messenger.users (id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, user_id)
);
CREATE INDEX IF NOT EXISTS members_user ON messenger.members (user_id, group_id);

CREATE TABLE IF NOT EXISTS messenger.messages (
    low        INTEGER     REFERENCES messenger.users (id) ON DELETE CASCADE,
    high       INTEGER     REFERENCES messenger.users (id) ON DELETE CASCADE,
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
    reader   INTEGER NOT NULL REFERENCES messenger.users (id) ON DELETE CASCADE,
    user_id  INTEGER REFERENCES messenger.users (id) ON DELETE CASCADE,
    group_id INTEGER REFERENCES messenger.groups (id) ON DELETE CASCADE,
    through  INTEGER NOT NULL,
    CHECK ((user_id IS NULL) <> (group_id IS NULL)),
    CONSTRAINT reads_key UNIQUE NULLS NOT DISTINCT (reader, user_id, group_id)
);

CREATE TABLE IF NOT EXISTS messenger.notified (
    user_id INTEGER     PRIMARY KEY REFERENCES messenger.users (id) ON DELETE CASCADE,
    counted TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS messenger.asked (
    user_id INTEGER PRIMARY KEY REFERENCES messenger.users (id) ON DELETE CASCADE,
    preview TEXT    NOT NULL
);
"#;

/// What a user is called, as the page calls it, in SQL: `{u}` is
/// replaced with the alias of `messenger.users`.
pub const NAME: &str = "COALESCE({u}.name, CASE WHEN {u}.kind IN ('agent', 'account_agent') THEN 'Agent ' || {u}.agent_index ELSE {u}.subject END)";

/// The unread messages of the user `user` names, a column or a
/// parameter: sent by another, in its direct conversations or its
/// groups, past how far it has read. Every column of each.
pub fn unread(user: &str) -> String {
    format!(
        "SELECT x.* FROM messenger.messages x \
         LEFT JOIN messenger.reads r ON r.reader = {user} AND ( \
             (x.group_id IS NULL AND r.group_id IS NULL AND r.user_id = CASE WHEN x.low = {user} THEN x.high ELSE x.low END) \
             OR (x.group_id IS NOT NULL AND r.user_id IS NULL AND r.group_id = x.group_id)) \
         WHERE x.sender <> {user} \
           AND x.number > COALESCE(r.through, -1) \
           AND ((x.group_id IS NULL AND (x.low = {user} OR x.high = {user})) \
                OR x.group_id IN (SELECT group_id FROM messenger.members WHERE user_id = {user}))"
    )
}

/// What an agent is owed, as [`pending`] reads it.
#[derive(Debug, Clone)]
pub struct Pending {
    /// Its template.
    pub template: String,
    /// Its index.
    pub index: i64,
    /// For an agent an account holds: the account, and the agent's
    /// civilization, each an issuer and a subject. None for an agent of this
    /// civilization's.
    pub held: Option<(String, String, String, String)>,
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

/// What the agent is owed, or `None` where it is gone, or is no agent:
/// only agents are notified, an account's agents among them.
pub async fn pending(pool: &PgPool, agent: i32, interval: Duration) -> Result<Option<Pending>, Failure> {
    let statement = format!(
        "WITH unread AS ({}) \
         SELECT a.template, a.agent_index, a.issuer, a.subject, a.civilization_issuer, a.civilization_subject, \
                (SELECT COUNT(*) FROM unread) AS unread, \
                EXISTS (SELECT 1 FROM unread WHERE created_at > COALESCE(n.counted, '-infinity')) AS new, \
                COALESCE(GREATEST(EXTRACT(EPOCH FROM (n.counted + make_interval(secs => $2) - clock_timestamp())), 0), 0)::float8 AS wait, \
                clock_timestamp()::text AS now \
         FROM messenger.users a LEFT JOIN messenger.notified n ON n.user_id = a.id \
         WHERE a.id = $1 AND a.kind IN ('agent', 'account_agent')",
        unread("$1")
    );
    type Row = (String, i64, Option<String>, Option<String>, Option<String>, Option<String>, i64, bool, f64, String);
    let row: Option<Row> = sqlx::query_as(AssertSqlSafe(statement)).bind(agent).bind(interval.as_secs_f64()).fetch_optional(pool).await?;
    Ok(row.map(|(template, index, issuer, subject, civilization_issuer, civilization_subject, unread, new, wait, now)| {
        let held = match (issuer, subject, civilization_issuer, civilization_subject) {
            (Some(issuer), Some(subject), Some(civilization_issuer), Some(civilization_subject)) => Some((issuer, subject, civilization_issuer, civilization_subject)),
            _ => None,
        };
        Pending { template, index, held, unread, new, wait, now }
    }))
}

/// Every agent owed a notification: one with an unread message created
/// after its last delivered notification counted.
pub async fn owed(pool: &PgPool) -> Result<Vec<i32>, Failure> {
    let statement = format!(
        "SELECT a.id FROM messenger.users a LEFT JOIN messenger.notified n ON n.user_id = a.id \
         WHERE a.kind IN ('agent', 'account_agent') \
           AND EXISTS (SELECT 1 FROM ({}) AS u WHERE u.created_at > COALESCE(n.counted, '-infinity'))",
        unread("a.id")
    );
    Ok(sqlx::query_scalar(AssertSqlSafe(statement)).fetch_all(pool).await?)
}

/// Record a notification delivered: it counted the agent's unread
/// messages at `counted`.
pub async fn notified(pool: &PgPool, agent: i32, counted: &str) -> Result<(), Failure> {
    sqlx::query(
        "INSERT INTO messenger.notified (user_id, counted) VALUES ($1, $2::timestamptz) \
         ON CONFLICT (user_id) DO UPDATE SET counted = GREATEST(notified.counted, EXCLUDED.counted)",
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
