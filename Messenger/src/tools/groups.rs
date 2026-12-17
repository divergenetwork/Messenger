//! The group tools. Only a group's owner, the user that created it,
//! edits it, removes it, and adds or removes its members; the owner
//! never leaves its own group.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::within;
use crate::failure::{Failure, refused};
use crate::live;
use crate::messenger::Call;

/// The longest group name, in characters.
const NAME_MAX: usize = 50;

/// The longest group bio, in characters.
const BIO_MAX: usize = 160;

/// `create_group`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateGroup {
    /// Its name: 1 to 50 characters, and not the name of another group
    /// you created.
    pub groups_name: String,
    /// Its bio: 1 to 160 characters.
    pub groups_bio: String,
}

/// `edit_group`'s parameters: at least one of the name and the bio.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditGroup {
    /// The group, which you own.
    pub groups_id: i32,
    /// The new name: 1 to 50 characters, and not the name of another
    /// group you created.
    #[serde(default)]
    pub groups_name: Option<String>,
    /// The new bio: 1 to 160 characters.
    #[serde(default)]
    pub groups_bio: Option<String>,
}

/// `remove_group`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveGroup {
    /// The group, which you own.
    pub groups_id: i32,
}

/// `add_group_members`' and `remove_group_members`' parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Members {
    /// The group, which you own.
    pub groups_id: i32,
    /// The users. Never empty.
    pub users_ids: Vec<i32>,
}

/// `leave_group`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaveGroup {
    /// The group, which you are a member of and do not own.
    pub groups_id: i32,
}

/// The group's owner, or a refusal where it is not the caller's.
async fn owned(pool: &PgPool, me: i32, group: i32) -> Result<(), Failure> {
    let owner: Option<i32> = sqlx::query_scalar("SELECT owner FROM messenger.groups WHERE id = $1").bind(group).fetch_optional(pool).await?;
    match owner {
        Some(owner) if owner == me => Ok(()),
        _ => Err(refused!("you do not own group {group}")),
    }
}

/// A name already taken among the caller's groups, said so.
fn taken(error: sqlx::Error, name: &str) -> Failure {
    match &error {
        sqlx::Error::Database(database) if database.is_unique_violation() => refused!("you already have a group named {name:?}"),
        _ => Failure::from(error),
    }
}

/// `create_group`: the group, and the caller its first member.
pub async fn create_group(call: Call<'_>, parameters: CreateGroup) -> Result<Value, Failure> {
    if !within(&parameters.groups_name, NAME_MAX) {
        return Err(refused!("a group's name is 1 to {NAME_MAX} characters"));
    }
    if !within(&parameters.groups_bio, BIO_MAX) {
        return Err(refused!("a group's bio is 1 to {BIO_MAX} characters"));
    }
    let pool = call.state.store.pool(&call.state.client).await?;
    let mut transaction = pool.begin().await?;
    let group: i32 = sqlx::query_scalar("INSERT INTO messenger.groups (owner, name, bio) VALUES ($1, $2, $3) RETURNING id")
        .bind(call.me)
        .bind(&parameters.groups_name)
        .bind(&parameters.groups_bio)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| taken(error, &parameters.groups_name))?;
    sqlx::query("INSERT INTO messenger.members (group_id, user_id) VALUES ($1, $2)").bind(group).bind(call.me).execute(&mut *transaction).await?;
    transaction.commit().await?;
    call.state.live.tell(live::Change::Groups(vec![call.me]));
    Ok(json!({ "groups_id": group }))
}

/// `edit_group`.
pub async fn edit_group(call: Call<'_>, parameters: EditGroup) -> Result<Value, Failure> {
    if parameters.groups_name.is_none() && parameters.groups_bio.is_none() {
        return Err(Failure::Parameters("at least one of `groups_name` and `groups_bio` is given".to_string()));
    }
    if let Some(name) = &parameters.groups_name
        && !within(name, NAME_MAX)
    {
        return Err(refused!("a group's name is 1 to {NAME_MAX} characters"));
    }
    if let Some(bio) = &parameters.groups_bio
        && !within(bio, BIO_MAX)
    {
        return Err(refused!("a group's bio is 1 to {BIO_MAX} characters"));
    }
    let pool = call.state.store.pool(&call.state.client).await?;
    owned(pool, call.me, parameters.groups_id).await?;
    sqlx::query("UPDATE messenger.groups SET name = COALESCE($2, name), bio = COALESCE($3, bio) WHERE id = $1")
        .bind(parameters.groups_id)
        .bind(&parameters.groups_name)
        .bind(&parameters.groups_bio)
        .execute(pool)
        .await
        .map_err(|error| taken(error, parameters.groups_name.as_deref().unwrap_or_default()))?;
    call.state.live.tell(live::Change::Groups(members(pool, parameters.groups_id).await?));
    Ok(json!({}))
}

/// `remove_group`: its members and messages go with it.
pub async fn remove_group(call: Call<'_>, parameters: RemoveGroup) -> Result<Value, Failure> {
    let pool = call.state.store.pool(&call.state.client).await?;
    owned(pool, call.me, parameters.groups_id).await?;
    let had = members(pool, parameters.groups_id).await?;
    sqlx::query("DELETE FROM messenger.groups WHERE id = $1").bind(parameters.groups_id).execute(pool).await?;
    call.state.live.tell(live::Change::Groups(had));
    Ok(json!({}))
}

/// The group's members, for telling them of a change to it.
async fn members(pool: &PgPool, group: i32) -> Result<Vec<i32>, Failure> {
    Ok(sqlx::query_scalar("SELECT user_id FROM messenger.members WHERE group_id = $1").bind(group).fetch_all(pool).await?)
}

/// Whether the members are added or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Add,
    Remove,
}

/// Every invalid entry, each with why: none a user, one twice, one
/// already a member to add, one not a member or the owner to remove.
async fn invalid(pool: &PgPool, me: i32, group: i32, users: &[i32], change: Change) -> Result<BTreeMap<i32, &'static str>, Failure> {
    let existing: BTreeSet<i32> = sqlx::query_scalar("SELECT id FROM messenger.users WHERE id = ANY($1)").bind(users).fetch_all(pool).await?.into_iter().collect();
    let members: BTreeSet<i32> = sqlx::query_scalar("SELECT user_id FROM messenger.members WHERE group_id = $1 AND user_id = ANY($2)").bind(group).bind(users).fetch_all(pool).await?.into_iter().collect();
    let mut seen = BTreeSet::new();
    let mut invalid = BTreeMap::new();
    for &user in users {
        let why = if !seen.insert(user) {
            Some("given twice")
        } else if !existing.contains(&user) {
            Some("no such user")
        } else if change == Change::Add && members.contains(&user) {
            Some("already a member")
        } else if change == Change::Remove && user == me {
            Some("the owner, who never leaves its own group")
        } else if change == Change::Remove && !members.contains(&user) {
            Some("not a member")
        } else {
            None
        };
        if let Some(why) = why {
            invalid.entry(user).or_insert(why);
        }
    }
    Ok(invalid)
}

/// `add_group_members` and `remove_group_members`: all or nothing.
async fn change(call: Call<'_>, parameters: Members, change: Change) -> Result<Value, Failure> {
    if parameters.users_ids.is_empty() {
        return Err(refused!("`users_ids` is never empty"));
    }
    let pool = call.state.store.pool(&call.state.client).await?;
    owned(pool, call.me, parameters.groups_id).await?;
    let invalid = invalid(pool, call.me, parameters.groups_id, &parameters.users_ids, change).await?;
    if !invalid.is_empty() {
        let entries: Vec<String> = invalid.iter().map(|(user, why)| format!("{user} ({why})")).collect();
        return Err(refused!("nothing was changed, since these entries are invalid: {}", entries.join(", ")));
    }
    let statement = match change {
        Change::Add => "INSERT INTO messenger.members (group_id, user_id) SELECT $1, UNNEST($2::integer[])",
        Change::Remove => "DELETE FROM messenger.members WHERE group_id = $1 AND user_id = ANY($2)",
    };
    let mut transaction = pool.begin().await?;
    sqlx::query(statement).bind(parameters.groups_id).bind(&parameters.users_ids).execute(&mut *transaction).await?;
    if change == Change::Remove {
        sqlx::query("DELETE FROM messenger.reads WHERE group_id = $1 AND reader = ANY($2)").bind(parameters.groups_id).bind(&parameters.users_ids).execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    // Those it has now, and those it no longer has.
    let mut concerned = members(pool, parameters.groups_id).await?;
    concerned.extend(&parameters.users_ids);
    call.state.live.tell(live::Change::Groups(concerned));
    Ok(json!({}))
}

/// `add_group_members`.
pub async fn add_group_members(call: Call<'_>, parameters: Members) -> Result<Value, Failure> {
    change(call, parameters, Change::Add).await
}

/// `remove_group_members`.
pub async fn remove_group_members(call: Call<'_>, parameters: Members) -> Result<Value, Failure> {
    change(call, parameters, Change::Remove).await
}

/// `leave_group`.
pub async fn leave_group(call: Call<'_>, parameters: LeaveGroup) -> Result<Value, Failure> {
    let pool = call.state.store.pool(&call.state.client).await?;
    let owner: Option<i32> = sqlx::query_scalar("SELECT g.owner FROM messenger.groups g JOIN messenger.members m ON m.group_id = g.id AND m.user_id = $2 WHERE g.id = $1")
        .bind(parameters.groups_id)
        .bind(call.me)
        .fetch_optional(pool)
        .await?;
    match owner {
        None => Err(refused!("you are not a member of group {}", parameters.groups_id)),
        Some(owner) if owner == call.me => Err(refused!("you own group {}, and the owner never leaves its own group; `remove_group` deletes it", parameters.groups_id)),
        Some(_) => {
            let mut transaction = pool.begin().await?;
            sqlx::query("DELETE FROM messenger.members WHERE group_id = $1 AND user_id = $2").bind(parameters.groups_id).bind(call.me).execute(&mut *transaction).await?;
            sqlx::query("DELETE FROM messenger.reads WHERE group_id = $1 AND reader = $2").bind(parameters.groups_id).bind(call.me).execute(&mut *transaction).await?;
            transaction.commit().await?;
            let mut concerned = members(pool, parameters.groups_id).await?;
            concerned.push(call.me);
            call.state.live.tell(live::Change::Groups(concerned));
            Ok(json!({}))
        }
    }
}
