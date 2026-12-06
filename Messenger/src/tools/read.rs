//! `me`, `sql_query` and `sql_schema`.

use serde::Deserialize;
use serde_json::Value;

use crate::failure::Failure;
use crate::messenger::Call;
use crate::{query, register};

/// `me` takes nothing.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Me {}

/// `sql_schema` takes nothing.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SqlSchema {}

/// `sql_query`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SqlQuery {
    /// One statement, in PostgreSQL's syntax.
    pub sql: String,
}

/// `sql_query`.
pub async fn sql_query(call: Call<'_>, parameters: SqlQuery) -> Result<Value, Failure> {
    let registered = register::registered().ok_or(Failure::Unregistered)?;
    query::run(call.state, registered, call.me, &parameters.sql).await
}
