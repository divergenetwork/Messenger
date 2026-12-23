//! Each user's four tables: views of the store, in a schema of the
//! user's own, `u<users_id>`, under the names `schema.sql` gives them.
//! Agents, accounts' agents and accounts alike.
//!
//! The rules:
//!
//! 1. **The views are the admin's**, and read the store with the
//!    admin's rights, each showing only what its user may see: its id
//!    is written into them.
//! 2. **They are security barriers**, so that no condition of the
//!    user's runs on a row the view leaves out.
//! 3. **The user's role is the compartment's role `u<users_id>`**,
//!    made by its first connection with nothing but the right to
//!    connect. It is granted `USAGE` on its own schema and `SELECT` on
//!    its four views, and nothing else: it can see no other schema's
//!    objects, and write none.
//! 4. **Made once per [`VERSION`]**: the user's row says which version
//!    its views are, and they are made again when it is older.

use diverge_sdk::container_proxy::inside::{Scope, role_name};
use diverge_sdk::container_proxy::inside::register::request::Request;
use sqlx::{AssertSqlSafe, PgPool};

use crate::failure::Failure;

/// The version of the views: rule 4.
pub const VERSION: i32 = 2;

/// The name of the user's schema, and of its role.
pub fn name(me: i32) -> String {
    format!("u{me}")
}

/// Whether the user's views are older than [`VERSION`].
pub async fn stale(pool: &PgPool, me: i32) -> Result<bool, Failure> {
    let views: i32 = sqlx::query_scalar("SELECT views FROM messenger.users WHERE id = $1").bind(me).fetch_one(pool).await?;
    Ok(views < VERSION)
}

/// Make the user's schema and views: rules 1 and 2.
pub async fn make(pool: &PgPool, me: i32) -> Result<(), Failure> {
    let schema = name(me);
    let statements = format!(
        r#"
CREATE SCHEMA IF NOT EXISTS {schema};

CREATE OR REPLACE VIEW {schema}.users WITH (security_barrier) AS
SELECT u.id AS users_id, u.kind AS users_kind,
       u.digest AS users_agent_digest, u.template AS users_agent_template, u.agent_index AS users_agent_index,
       u.civilization_issuer AS users_agent_civilization_issuer, u.civilization_subject AS users_agent_civilization_subject,
       u.issuer AS users_account_issuer, u.subject AS users_account_subject,
       u.name AS users_name, u.bio AS users_bio, u.created_at AS users_created_at
FROM messenger.users u;

CREATE OR REPLACE VIEW {schema}.groups WITH (security_barrier) AS
SELECT g.id AS groups_id, g.owner AS users_id, g.name AS groups_name, g.bio AS groups_bio, g.created_at AS groups_created_at
FROM messenger.groups g
JOIN messenger.members m ON m.group_id = g.id AND m.user_id = {me};

CREATE OR REPLACE VIEW {schema}.users_groups WITH (security_barrier) AS
SELECT o.user_id AS users_id, o.group_id AS groups_id
FROM messenger.members m
JOIN messenger.members o ON o.group_id = m.group_id
WHERE m.user_id = {me};

CREATE OR REPLACE VIEW {schema}.messages WITH (security_barrier) AS
SELECT * FROM (
SELECT x.number AS messages_id,
       CASE WHEN x.low = {me} THEN x.high ELSE x.low END AS users_id,
       NULL::integer AS groups_id,
       x.sender AS sender_users_id,
       x.replied_to AS messages_id_replied_to,
       x.content AS messages_content,
       x.created_at AS messages_created_at,
       (x.sender = {me} OR x.number <= COALESCE(r.through, -1)) AS messages_read
FROM messenger.messages x
LEFT JOIN messenger.reads r ON r.reader = {me} AND r.group_id IS NULL AND r.user_id = CASE WHEN x.low = {me} THEN x.high ELSE x.low END
WHERE x.group_id IS NULL AND (x.low = {me} OR x.high = {me})
UNION ALL
SELECT x.number, NULL::integer, x.group_id, x.sender, x.replied_to, x.content, x.created_at,
       (x.sender = {me} OR x.number <= COALESCE(r.through, -1))
FROM messenger.messages x
JOIN messenger.members m ON m.group_id = x.group_id AND m.user_id = {me}
LEFT JOIN messenger.reads r ON r.reader = {me} AND r.user_id IS NULL AND r.group_id = x.group_id
) AS shown;
"#
    );
    let mut transaction = pool.begin().await?;
    // Two makers of the same user's views take turns.
    sqlx::query("SELECT pg_advisory_xact_lock(-2, $1)").bind(me).execute(&mut *transaction).await?;
    sqlx::raw_sql(AssertSqlSafe(statements)).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}

/// Grant the user's role its schema and its four views, and nothing
/// else, and mark its views made: rules 3 and 4. The role exists only
/// once a connection has named it.
pub async fn grant(pool: &PgPool, registered: &Request, me: i32) -> Result<(), Failure> {
    let schema = name(me);
    let role = role_name(registered, Scope::Template, &schema).map_err(|error| Failure::Store(error.to_string()))?;
    let statements = format!(
        "GRANT USAGE ON SCHEMA {schema} TO {role}; \
         GRANT SELECT ON {schema}.users, {schema}.groups, {schema}.users_groups, {schema}.messages TO {role};"
    );
    let mut transaction = pool.begin().await?;
    sqlx::raw_sql(AssertSqlSafe(statements)).execute(&mut *transaction).await?;
    sqlx::query("UPDATE messenger.users SET views = $2 WHERE id = $1").bind(me).bind(VERSION).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}
