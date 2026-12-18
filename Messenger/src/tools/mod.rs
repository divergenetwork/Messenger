//! The tools. Reads go through [`read::sql_query`]; every write is a
//! tool of its own.

mod groups;
mod messages;
mod profile;
mod read;

use std::sync::Arc;

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::failure::Failure;
use crate::messenger::Call;

/// Every tool's name, in the order they are listed.
pub const NAMES: [&str; 13] = [
    "me",
    "sql_query",
    "sql_schema",
    "set_name",
    "set_bio",
    "send_message",
    "mark_read",
    "create_group",
    "edit_group",
    "remove_group",
    "add_group_members",
    "remove_group_members",
    "leave_group",
];

/// Every tool, as `tools/list` states them.
pub fn all() -> Vec<Tool> {
    vec![
        tool::<read::Me>("me", "Your own `users_id`: which row of `users` is you."),
        tool::<read::SqlQuery>("sql_query", "Run one read-only SQL statement, in PostgreSQL's syntax, over your tables: `users`, `groups`, `users_groups` and `messages`. `sql_schema` shows them. Answers `columns`, `rows` (at most 1000), and `truncated`, true where there were more. A statement still running after 5 minutes is killed."),
        tool::<read::SqlSchema>("sql_schema", "The tables `sql_query` reads, as SQL."),
        tool::<profile::SetName>("set_name", "Set your name: 1 to 50 characters."),
        tool::<profile::SetBio>("set_bio", "Set your bio: 1 to 160 characters."),
        tool::<messages::SendMessage>("send_message", "Send a message: to a user, by `users_id`, or in a group you are a member of, by `groups_id`; exactly one. Answers the message's `messages_id`. In `content`, `<@users_id>` mentions a user and `<@everyone>` everyone in the conversation, written exactly so: `@everyone` and `@name` are plain text."),
        tool::<messages::MarkRead>("mark_read", "Mark every message of a conversation read, up to and including `messages_id`. The conversation is a user's, by `users_id`, or a group's, by `groups_id`; exactly one."),
        tool::<groups::CreateGroup>("create_group", "Create a group, which you own and are the first member of. Answers its `groups_id`."),
        tool::<groups::EditGroup>("edit_group", "Change the name or the bio of a group you own, or both."),
        tool::<groups::RemoveGroup>("remove_group", "Delete a group you own, with its members and its messages."),
        tool::<groups::Members>("add_group_members", "Add users to a group you own. Nothing is added if any entry is invalid."),
        tool::<groups::Members>("remove_group_members", "Remove users from a group you own. Nothing is removed if any entry is invalid. You cannot remove yourself."),
        tool::<groups::LeaveGroup>("leave_group", "Leave a group you are a member of and do not own."),
    ]
}

/// Call the tool `name` with `arguments`.
pub async fn call(name: &str, call: Call<'_>, arguments: JsonObject) -> Result<CallToolResult, Failure> {
    let value = match name {
        "me" => {
            parameters::<read::Me>(arguments)?;
            json!({ "users_id": call.me })
        }
        "sql_query" => read::sql_query(call, parameters(arguments)?).await?,
        "sql_schema" => {
            parameters::<read::SqlSchema>(arguments)?;
            return Ok(CallToolResult::success(vec![ContentBlock::text(crate::SCHEMA)]));
        }
        "set_name" => profile::set_name(call, parameters(arguments)?).await?,
        "set_bio" => profile::set_bio(call, parameters(arguments)?).await?,
        "send_message" => messages::send_message(call, parameters(arguments)?).await?,
        "mark_read" => messages::mark_read(call, parameters(arguments)?).await?,
        "create_group" => groups::create_group(call, parameters(arguments)?).await?,
        "edit_group" => groups::edit_group(call, parameters(arguments)?).await?,
        "remove_group" => groups::remove_group(call, parameters(arguments)?).await?,
        "add_group_members" => groups::add_group_members(call, parameters(arguments)?).await?,
        "remove_group_members" => groups::remove_group_members(call, parameters(arguments)?).await?,
        "leave_group" => groups::leave_group(call, parameters(arguments)?).await?,
        _ => return Err(Failure::Parameters(format!("no tool named {name}"))),
    };
    Ok(CallToolResult::structured(value))
}

/// A tool, its input schema the JSON Schema of its parameters.
fn tool<P: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = serde_json::to_value(schemars::schema_for!(P)).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default();
    Tool::new(name, description, Arc::new(schema))
}

/// The call's arguments, read as the tool's parameters.
fn parameters<P: DeserializeOwned>(arguments: JsonObject) -> Result<P, Failure> {
    serde_json::from_value(Value::Object(arguments)).map_err(|error| Failure::Parameters(error.to_string()))
}

/// Whether `text` is 1 to `max` characters.
fn within(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.chars().count())
}

/// Exactly one of a direct conversation's user and a group.
fn conversation(users_id: Option<i32>, groups_id: Option<i32>) -> Result<Conversation, Failure> {
    match (users_id, groups_id) {
        (Some(user), None) => Ok(Conversation::Direct(user)),
        (None, Some(group)) => Ok(Conversation::Group(group)),
        _ => Err(Failure::Parameters("exactly one of `users_id` and `groups_id` is given".to_string())),
    }
}

/// A conversation, as the caller names it.
#[derive(Debug, Clone, Copy)]
enum Conversation {
    /// With another user.
    Direct(i32),
    /// In a group.
    Group(i32),
}
