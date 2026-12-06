//! `sql_query`: the caller's SQL, read-only, over its own four tables.
//!
//! The rules:
//!
//! 1. **The views first.** Where the caller's are older than
//!    [`views::VERSION`], they are made.
//! 2. **One connection, as the caller's own role**, opened for the one
//!    query and closed after it. Its first opening makes the role, and
//!    the role is then granted its views.
//! 3. **The tables are found as `schema.sql` names them**: the
//!    connection's `search_path` is the caller's schema.
//! 4. **Read-only**, by the role's grants, and every transaction is
//!    read-only besides. A statement runs at most [`TIMEOUT`].
//! 5. **One statement**, prepared as written, so an error points into
//!    the caller's own SQL. Its columns are the answer's `columns`.
//! 6. **At most [`MAX_ROWS`] rows**; `truncated` says there were more.
//!    Each value is as Postgres writes it in JSON.

use std::time::Duration;

use diverge_sdk::container_proxy::inside::Scope;
use diverge_sdk::container_proxy::inside::register::request::Request;
use serde_json::{Map, Value, json};
use sqlx::{AssertSqlSafe, Column as _, Connection as _, Executor as _, PgConnection, SqlSafeStr as _, Statement as _};

use crate::failure::Failure;
use crate::messenger::State;
use crate::views;

/// The most rows an answer carries: rule 6.
pub const MAX_ROWS: usize = 1000;

/// The longest a statement runs: rule 4.
pub const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Run the caller's SQL: rules 1 to 6.
pub async fn run(state: &State, registered: &Request, me: i32, sql: &str) -> Result<Value, Failure> {
    let sql = sql.trim().trim_end_matches(|character: char| character == ';' || character.is_whitespace());
    if sql.is_empty() {
        return Err(Failure::Parameters("`sql` is empty".to_string()));
    }
    let pool = state.store.pool(&state.client).await?;
    // Rule 1.
    let stale = views::stale(pool, me).await?;
    if stale {
        views::make(pool, me).await?;
    }
    // Rule 2.
    let schema = views::name(me);
    let mut connection = PgConnection::connect(&state.client.postgres_url_as(Scope::Template, &schema)).await?;
    if stale {
        views::grant(pool, registered, me).await?;
    }
    let outcome = answer(&mut connection, &schema, sql).await;
    let _ = connection.close().await;
    outcome
}

/// Rules 3 to 6, on the caller's connection.
async fn answer(connection: &mut PgConnection, schema: &str, sql: &str) -> Result<Value, Failure> {
    // Rules 3 and 4.
    sqlx::raw_sql(AssertSqlSafe(format!(
        "SET search_path = {schema}; SET statement_timeout = {}; SET default_transaction_read_only = on;",
        TIMEOUT.as_millis()
    )))
    .execute(&mut *connection)
    .await?;
    // Rule 5.
    let statement = connection.prepare(AssertSqlSafe(sql.to_string()).into_sql_str()).await.map_err(said)?;
    let columns: Vec<Value> = statement.columns().iter().map(|column| Value::String(column.name().to_string())).collect();
    // Rule 6: each row as an anonymous record's JSON, whose members
    // are `f1`, `f2`, … in the columns' order.
    let wrapped = format!("SELECT row_to_json(ROW(t.*))::text FROM (\n{sql}\n) AS t LIMIT {}", MAX_ROWS + 1);
    let mut rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(wrapped)).fetch_all(&mut *connection).await.map_err(said)?;
    let truncated = rows.len() > MAX_ROWS;
    rows.truncate(MAX_ROWS);
    let rows = rows
        .iter()
        .map(|row| serde_json::from_str::<Map<String, Value>>(row).map(|row| Value::Array(row.into_iter().map(|(_, value)| value).collect())))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::Store(error.to_string()))?;
    Ok(json!({ "columns": columns, "rows": rows, "truncated": truncated }))
}

/// The database's own words, for an error of the caller's SQL.
fn said(error: sqlx::Error) -> Failure {
    match error {
        sqlx::Error::Database(error) => Failure::Query(error.message().to_string()),
        error => Failure::Store(error.to_string()),
    }
}
