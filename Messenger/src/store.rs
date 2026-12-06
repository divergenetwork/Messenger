//! The backing store: the template compartment, as its owner.
//!
//! Every agent's tables are views of these, made per agent by
//! [`views`](crate::views). The store is the schema `messenger`, which
//! no agent's role may use.
//!
//! - `agents`: one row per attached agent. An id is never given twice:
//!   a removed agent's id stays reserved.
//! - `groups`, and `members`, a row per member of each.
//! - `messages`: a direct message by its two agents, `low` < `high`; a
//!   group message by its group. `number` counts each conversation's
//!   messages from 0. The sender is no key, and outlives its agent.
//! - `reads`: how far each agent has read each conversation, by the
//!   conversation's other agent or its group.
//!
//! Removing an agent removes, by cascade, its memberships, the groups
//! it owns with their messages, and its direct conversations; the
//! messages it sent in other groups stay.

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::container_proxy::inside::Scope;
use sqlx::PgPool;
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
"#;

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
