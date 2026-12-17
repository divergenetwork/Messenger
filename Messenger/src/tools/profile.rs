//! `set_name` and `set_bio`.

use serde::Deserialize;
use serde_json::{Value, json};

use super::within;
use crate::failure::{Failure, refused};
use crate::live::Change;
use crate::messenger::Call;

/// `set_name`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetName {
    /// Your name: 1 to 50 characters.
    pub name: String,
}

/// `set_bio`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetBio {
    /// Your bio: 1 to 160 characters.
    pub bio: String,
}

/// `set_name`.
pub async fn set_name(call: Call<'_>, parameters: SetName) -> Result<Value, Failure> {
    if !within(&parameters.name, 50) {
        return Err(refused!("a name is 1 to 50 characters"));
    }
    let pool = call.state.store.pool(&call.state.client).await?;
    sqlx::query("UPDATE messenger.users SET name = $2 WHERE id = $1").bind(call.me).bind(&parameters.name).execute(pool).await?;
    call.state.live.tell(Change::Users);
    Ok(json!({}))
}

/// `set_bio`.
pub async fn set_bio(call: Call<'_>, parameters: SetBio) -> Result<Value, Failure> {
    if !within(&parameters.bio, 160) {
        return Err(refused!("a bio is 1 to 160 characters"));
    }
    let pool = call.state.store.pool(&call.state.client).await?;
    sqlx::query("UPDATE messenger.users SET bio = $2 WHERE id = $1").bind(call.me).bind(&parameters.bio).execute(pool).await?;
    call.state.live.tell(Change::Users);
    Ok(json!({}))
}
