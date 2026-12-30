//! `send_message` and `mark_read`.

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::{Conversation, conversation};
use crate::failure::{Failure, refused};
use crate::live::{Change, Seen};
use crate::messenger::Call;
use crate::asks::{self, Sent};
use crate::notify;

/// `send_message`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendMessage {
    /// The user to send it to, for a direct message.
    #[serde(default)]
    pub users_id: Option<i32>,
    /// The group to send it in, for a group message.
    #[serde(default)]
    pub groups_id: Option<i32>,
    /// The `messages_id` of the message it replies to, in the same
    /// conversation.
    #[serde(default)]
    pub messages_id_replied_to: Option<i32>,
    /// What it says. Never empty. `<@users_id>` mentions a user, and
    /// `<@everyone>` everyone in the conversation.
    pub content: String,
}

/// `mark_read`'s parameters.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MarkRead {
    /// The user of a direct conversation.
    #[serde(default)]
    pub users_id: Option<i32>,
    /// A group's conversation.
    #[serde(default)]
    pub groups_id: Option<i32>,
    /// Every message of the conversation up to and including this one
    /// is marked read.
    pub messages_id: i32,
}

/// A conversation the caller is in, as the store keys it.
#[derive(Debug, Clone, Copy)]
enum Key {
    /// A direct conversation, by its two users, `low` < `high`.
    Direct { low: i32, high: i32 },
    /// A group's.
    Group(i32),
}

/// The conversation, if the caller is in it: a direct one with a
/// user that is not the caller and exists, or a group's the caller
/// is a member of.
async fn key(pool: &PgPool, me: i32, conversation: Conversation) -> Result<Key, Failure> {
    match conversation {
        Conversation::Direct(user) => {
            if user == me {
                return Err(refused!("a direct conversation is with another user, not with yourself"));
            }
            let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM messenger.users WHERE id = $1)").bind(user).fetch_one(pool).await?;
            if !exists {
                return Err(refused!("there is no user {user}"));
            }
            Ok(Key::Direct { low: me.min(user), high: me.max(user) })
        }
        Conversation::Group(group) => {
            let member: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM messenger.members WHERE group_id = $1 AND user_id = $2)").bind(group).bind(me).fetch_one(pool).await?;
            if !member {
                return Err(refused!("you are not a member of group {group}"));
            }
            Ok(Key::Group(group))
        }
    }
}

/// How many messages the conversation has, which is the next one's
/// number.
async fn count(connection: &mut PgConnection, key: Key) -> Result<i32, Failure> {
    let count: i32 = match key {
        Key::Direct { low, high } => sqlx::query_scalar("SELECT COALESCE(MAX(number) + 1, 0) FROM messenger.messages WHERE low = $1 AND high = $2 AND group_id IS NULL").bind(low).bind(high).fetch_one(&mut *connection).await?,
        Key::Group(group) => sqlx::query_scalar("SELECT COALESCE(MAX(number) + 1, 0) FROM messenger.messages WHERE group_id = $1").bind(group).fetch_one(&mut *connection).await?,
    };
    Ok(count)
}

/// `send_message`: numbered under the conversation's lock, so two
/// sends never take one number.
pub async fn send_message(call: Call<'_>, parameters: SendMessage) -> Result<Value, Failure> {
    if parameters.content.is_empty() {
        return Err(refused!("a message is never empty"));
    }
    let pool = call.state.store.pool(&call.state.client).await?;
    let key = key(pool, call.me, conversation(parameters.users_id, parameters.groups_id)?).await?;
    let mut transaction = pool.begin().await?;
    let (lock_a, lock_b) = match key {
        Key::Direct { low, high } => (low, high),
        Key::Group(group) => (-1, group),
    };
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)").bind(lock_a).bind(lock_b).execute(&mut *transaction).await?;
    let number = count(&mut transaction, key).await?;
    if let Some(replied_to) = parameters.messages_id_replied_to
        && !(0..number).contains(&replied_to)
    {
        return Err(refused!("there is no message {replied_to} in this conversation"));
    }
    let (low, high, group) = match key {
        Key::Direct { low, high } => (Some(low), Some(high), None),
        Key::Group(group) => (None, None, Some(group)),
    };
    sqlx::query("INSERT INTO messenger.messages (low, high, group_id, number, sender, replied_to, content) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(low)
        .bind(high)
        .bind(group)
        .bind(number)
        .bind(call.me)
        .bind(parameters.messages_id_replied_to)
        .bind(&parameters.content)
        .execute(&mut *transaction)
        .await?;
    let recipients: Vec<i32> = match key {
        Key::Direct { low, high } => vec![if low == call.me { high } else { low }],
        Key::Group(group) => sqlx::query_scalar("SELECT user_id FROM messenger.members WHERE group_id = $1 AND user_id <> $2").bind(group).bind(call.me).fetch_all(&mut *transaction).await?,
    };
    transaction.commit().await?;
    call.state.live.tell(match key {
        Key::Direct { low, high } => Change::Direct([low, high]),
        Key::Group(group) => Change::Group { group, members: recipients.iter().copied().chain([call.me]).collect() },
    });
    for &recipient in &recipients {
        notify::kick(call.state, recipient).await;
    }
    let sent = Sent { sender: call.me, group: match key { Key::Group(group) => Some(group), Key::Direct { .. } => None }, replied_to: parameters.messages_id_replied_to, content: parameters.content };
    match asks::asked(pool, &sent, &recipients).await {
        Ok(asked) => {
            for account in asked {
                tokio::spawn(asks::ask(call.state.clone(), account, sent.clone()));
            }
        }
        Err(failure) => eprintln!("who message {number} asks could not be read: {failure}"),
    }
    Ok(json!({ "messages_id": number }))
}

/// `mark_read`: how far the caller has read only ever grows.
pub async fn mark_read(call: Call<'_>, parameters: MarkRead) -> Result<Value, Failure> {
    let pool = call.state.store.pool(&call.state.client).await?;
    let key = key(pool, call.me, conversation(parameters.users_id, parameters.groups_id)?).await?;
    let mut connection = pool.acquire().await?;
    let count = count(&mut connection, key).await?;
    if !(0..count).contains(&parameters.messages_id) {
        return Err(refused!("there is no message {} in this conversation", parameters.messages_id));
    }
    let (user, group) = match key {
        Key::Direct { low, high } => (Some(if low == call.me { high } else { low }), None),
        Key::Group(group) => (None, Some(group)),
    };
    sqlx::query(
        "INSERT INTO messenger.reads (reader, user_id, group_id, through) VALUES ($1, $2, $3, $4) \
         ON CONFLICT ON CONSTRAINT reads_key DO UPDATE SET through = GREATEST(reads.through, EXCLUDED.through)",
    )
    .bind(call.me)
    .bind(user)
    .bind(group)
    .bind(parameters.messages_id)
    .execute(&mut *connection)
    .await?;
    let seen = match key {
        Key::Direct { low, high } => Seen::User(if low == call.me { high } else { low }),
        Key::Group(group) => Seen::Group(group),
    };
    call.state.live.tell(Change::Read { reader: call.me, seen });
    tokio::spawn(asks::read(call.state.clone(), call.me));
    Ok(json!({}))
}
