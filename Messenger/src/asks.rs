//! Requests: telling an account what it has unread, when it does not
//! have Messenger's page open.
//!
//! An agent is told with a chat message ([`notify`](crate::notify)).
//! An account has no conversation to put one into, so Messenger makes a
//! request of it instead, which takes no answer and links to the page.
//!
//! The rules:
//!
//! 1. **An account is asked for what it would want to know at once**:
//!    a direct message to it, a message that replies to one of its
//!    own, or one that mentions it, by its id or as `<@everyone>`
//!    ([`mentions`](crate::mentions)). Nothing else makes a request.
//! 2. **Never while its page is open.** An account is connected while
//!    any stream of the page is open as it ([`Asks::connected`]). A
//!    message that comes then is seen there, and asks nothing.
//! 3. **One request per account.** A message that asks, where a
//!    request stands, withdraws it and makes a new one, of what is
//!    unread then.
//! 4. **The request is a preview and a count**: who wrote the message
//!    that made it, where, and what it says, cut at [`PREVIEW`]
//!    characters; how many messages are unread in all; and a table of
//!    the direct conversations with unread messages, with how many,
//!    and of the groups with unread messages that mention or reply to
//!    the account, with how many of those. Then the link to the page.
//! 5. **It is withdrawn when the account connects**, and when it has
//!    nothing unread left; and when the account leaves Messenger.
//! 6. **It outlives a stop.** A request that stands is kept in the
//!    store, `asked`, with its preview. When Messenger starts it is
//!    made again for each account kept there that still has something
//!    unread; one the civilization lets go is made again an [`INTERVAL`]
//!    later, while it is still owed.
//! 7. **One the authorizer refuses is not made again**, and is kept no
//!    longer: only another message that asks makes a request.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use diverge_sdk::civilization::client::Cancel;
use diverge_sdk::civilization::endpoints::requests::create;
use diverge_sdk::civilization::link::{Link, Tab, Target};
use diverge_sdk::shared::Identity;
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use sqlx::{AssertSqlSafe, PgPool};
use tokio::sync::Mutex;

use crate::failure::Failure;
use crate::mentions;
use crate::messenger::State;
use crate::register;
use crate::store;
use crate::sync::INTERVAL;

/// How many characters of the message that made a request it shows:
/// rule 4.
pub const PREVIEW: usize = 200;

/// The requests that stand, and the accounts connected.
#[derive(Default)]
pub struct Asks {
    /// What the open streams of the page hold between them, by `users_id`:
    /// rule 2. It is gone with the last of them.
    streams: Mutex<HashMap<i32, Weak<()>>>,
    /// The request that stands, by `users_id`: rule 3. Each is told
    /// apart from the one made after it by its number.
    standing: Mutex<HashMap<i32, (u64, Cancel)>>,
    /// The number the next request is given.
    next: AtomicU64,
}

/// One stream of the page, open: its account is connected while any
/// is held. Rules 2 and 5.
pub struct Connected {
    _open: Arc<()>,
}

impl Asks {
    /// Withdraw the requests of users who left Messenger: rule 5. The
    /// store forgets them with the users.
    pub async fn forget(&self, removed: &[i32]) {
        let mut standing = self.standing.lock().await;
        for user in removed {
            if let Some((_, cancel)) = standing.remove(user) {
                let _ = cancel.cancel().await;
            }
        }
    }

    /// The user is connected by a stream of the page, for as long as
    /// what this answers is held. The first withdraws its request:
    /// rule 5.
    pub async fn connected(state: &Arc<State>, user: i32) -> Connected {
        let mut streams = state.asks.streams.lock().await;
        if let Some(open) = streams.get(&user).and_then(Weak::upgrade) {
            return Connected { _open: open };
        }
        let open = Arc::new(());
        streams.retain(|_, open| open.strong_count() > 0);
        streams.insert(user, Arc::downgrade(&open));
        drop(streams);
        tokio::spawn(withdraw(state.clone(), user));
        Connected { _open: open }
    }

    /// Whether the user has the page open: rule 2.
    async fn is_connected(&self, user: i32) -> bool {
        self.streams.lock().await.get(&user).is_some_and(|open| open.strong_count() > 0)
    }
}

/// A message that may ask: who sent it, where, and what it says.
#[derive(Debug, Clone)]
pub struct Sent {
    pub sender: i32,
    pub group: Option<i32>,
    pub replied_to: Option<i32>,
    pub content: String,
}

/// Of `recipients`, the accounts `sent` asks: rule 1.
pub async fn asked(pool: &PgPool, sent: &Sent, recipients: &[i32]) -> Result<Vec<i32>, Failure> {
    let accounts: Vec<i32> = sqlx::query_scalar("SELECT id FROM messenger.users WHERE id = ANY($1) AND kind = 'account'").bind(recipients).fetch_all(pool).await?;
    let Some(group) = sent.group else { return Ok(accounts) };
    let replied: Option<i32> = match sent.replied_to {
        Some(number) => sqlx::query_scalar("SELECT sender FROM messenger.messages WHERE group_id = $1 AND number = $2").bind(group).bind(number).fetch_optional(pool).await?,
        None => None,
    };
    let (mentioned, everyone) = mentions::of(&sent.content);
    Ok(accounts.into_iter().filter(|account| everyone || mentioned.contains(account) || replied == Some(*account)).collect())
}

/// A message asked `user`: rules 2, 3 and 4. Its request, made again
/// of what is unread now, unless the user is connected.
pub async fn ask(state: Arc<State>, user: i32, sent: Sent) {
    if state.asks.is_connected(user).await {
        return;
    }
    let outcome = async {
        let pool = state.store.pool(&state.client).await?;
        let preview = preview(pool, &sent).await?;
        sqlx::query("INSERT INTO messenger.asked (user_id, preview) VALUES ($1, $2) ON CONFLICT (user_id) DO UPDATE SET preview = EXCLUDED.preview").bind(user).bind(&preview).execute(pool).await?;
        make(&state, pool, user, &preview).await
    }
    .await;
    if let Err(failure) = outcome {
        eprintln!("account {user}'s request could not be made: {failure}");
    }
}

/// Withdraw `user`'s request, and forget it: rule 5.
pub async fn withdraw(state: Arc<State>, user: i32) {
    let mut standing = state.asks.standing.lock().await;
    if let Some((_, cancel)) = standing.remove(&user) {
        let _ = cancel.cancel().await;
    }
    drop(standing);
    let forgotten = async { sqlx::query("DELETE FROM messenger.asked WHERE user_id = $1").bind(user).execute(state.store.pool(&state.client).await?).await.map_err(Failure::from) }.await;
    if let Err(failure) = forgotten {
        eprintln!("account {user}'s request could not be forgotten: {failure}");
    }
}

/// `user` read something: its request is withdrawn where nothing is
/// left unread. Rule 5.
pub async fn read(state: Arc<State>, user: i32) {
    let outcome = async {
        let pool = state.store.pool(&state.client).await?;
        let statement = format!("DELETE FROM messenger.asked WHERE user_id = $1 AND NOT EXISTS ({}) RETURNING user_id", store::unread("$1"));
        let done: Option<i32> = sqlx::query_scalar(AssertSqlSafe(statement)).bind(user).fetch_optional(pool).await?;
        Ok::<_, Failure>(done.is_some())
    }
    .await;
    match outcome {
        Ok(true) => withdraw(state, user).await,
        Ok(false) => {}
        Err(failure) => eprintln!("account {user}'s unread messages could not be counted: {failure}"),
    }
}

/// Rule 6: every request kept, made again where it is still owed, and
/// forgotten where it is not; tried again each interval until the
/// store can be reached.
pub async fn bootstrap(state: Arc<State>) {
    loop {
        let outcome = async {
            let pool = state.store.pool(&state.client).await?;
            let kept: Vec<(i32, String)> = sqlx::query_as("SELECT user_id, preview FROM messenger.asked").fetch_all(pool).await?;
            for (user, preview) in kept {
                again(&state, pool, user, Some(preview)).await?;
            }
            Ok::<_, Failure>(())
        }
        .await;
        match outcome {
            Ok(()) => return,
            Err(failure) => {
                eprintln!("the accounts' requests could not be read, and are read again in a minute: {failure}");
                tokio::time::sleep(INTERVAL).await;
            }
        }
    }
}

/// Make `user`'s kept request again where it is still owed: kept, not
/// connected, and something unread. `preview` where it is known.
/// Boxed, since a request let go is made again from within [`make`].
fn again<'a>(state: &'a Arc<State>, pool: &'a PgPool, user: i32, preview: Option<String>) -> BoxFuture<'a, Result<(), Failure>> {
    Box::pin(async move {
        if state.asks.is_connected(user).await {
            return Ok(());
        }
        let statement = format!("SELECT preview FROM messenger.asked WHERE user_id = $1 AND EXISTS ({})", store::unread("$1"));
        let owed: Option<String> = sqlx::query_scalar(AssertSqlSafe(statement)).bind(user).fetch_optional(pool).await?;
        match owed {
            Some(kept) => make(state, pool, user, &preview.unwrap_or(kept)).await,
            None => {
                sqlx::query("DELETE FROM messenger.asked WHERE user_id = $1").bind(user).execute(pool).await?;
                Ok(())
            }
        }
    })
}

/// Make `user`'s request, of what is unread now, withdrawing the one
/// that stood: rules 3 and 4. Rule 6: one the civilization lets go is made
/// again an interval later, while it is owed.
async fn make(state: &Arc<State>, pool: &PgPool, user: i32, preview: &str) -> Result<(), Failure> {
    let registered = register::registered().ok_or(Failure::Unregistered)?;
    let identity: Option<(String, String)> = sqlx::query_as("SELECT issuer, subject FROM messenger.users WHERE id = $1 AND kind = 'account'").bind(user).fetch_optional(pool).await?;
    let Some((issuer, subject)) = identity else { return Ok(()) };
    let link = Link::new(Target::Tool { template: registered.template.clone(), agent: None }, Tab::Frontend).map(|link| link.to_string());
    let text = text(preview, &unread(pool, user).await?, link.as_deref());
    let mut standing = state.asks.standing.lock().await;
    // Rule 2, again, now that no other request of the user is being made:
    // connected meanwhile, the request is not owed.
    if state.asks.is_connected(user).await {
        sqlx::query("DELETE FROM messenger.asked WHERE user_id = $1").bind(user).execute(pool).await?;
        return Ok(());
    }
    if let Some((_, cancel)) = standing.remove(&user) {
        let _ = cancel.cancel().await;
    }
    let (mut said, cancel) = state.civilization.ask(&state.client, Identity { issuer, subject }, &text).await?;
    let number = state.asks.next.fetch_add(1, Ordering::Relaxed);
    standing.insert(user, (number, cancel));
    drop(standing);
    let (state, preview) = (state.clone(), preview.to_string());
    tokio::spawn(async move {
        // Until it ends: withdrawn, or let go by the civilization.
        let last = loop {
            match said.next().await {
                Some(Ok(create::server::response::Frame::Created(_) | create::server::response::Frame::Responded(_))) => {}
                last => break last,
            }
        };
        let ours = {
            let mut standing = state.asks.standing.lock().await;
            let ours = standing.get(&user).is_some_and(|(at, _)| *at == number);
            if ours {
                standing.remove(&user);
            }
            ours
        };
        if !ours {
            return;
        }
        // Rule 7. A message that asked meanwhile has a preview of its own,
        // and is left kept.
        if let Some(Ok(create::server::response::Frame::Unauthorized | create::server::response::Frame::UnauthorizedWithMessage(_))) = &last {
            eprintln!("account {user}'s request was refused, and is not made again: {last:?}");
            let forgotten = async { sqlx::query("DELETE FROM messenger.asked WHERE user_id = $1 AND preview = $2").bind(user).bind(&preview).execute(state.store.pool(&state.client).await?).await.map_err(Failure::from) }.await;
            if let Err(failure) = forgotten {
                eprintln!("account {user}'s request could not be forgotten: {failure}");
            }
            return;
        }
        tokio::time::sleep(INTERVAL).await;
        let outcome = async { again(&state, state.store.pool(&state.client).await?, user, None).await }.await;
        if let Err(failure) = outcome {
            eprintln!("account {user}'s request was let go, and could not be made again: {failure}");
        }
    });
    Ok(())
}

/// What `user` has unread, as a request shows it: rule 4.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unread {
    /// How many messages, in all.
    pub total: i64,
    /// Each direct conversation with some, by the other user's name.
    pub direct: Vec<(String, i64)>,
    /// Each group with unread messages that mention or reply to the
    /// user, by its name, with how many of those.
    pub groups: Vec<(String, i64)>,
}

/// Rule 4's counts.
async fn unread(pool: &PgPool, user: i32) -> Result<Unread, Failure> {
    let unread = store::unread("$1");
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM ({unread}) u"))).bind(user).fetch_one(pool).await?;
    let direct: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {name}, COUNT(*) FROM ({unread}) u \
         JOIN messenger.users o ON o.id = CASE WHEN u.low = $1 THEN u.high ELSE u.low END \
         WHERE u.group_id IS NULL GROUP BY o.id ORDER BY MAX(u.created_at) DESC",
        name = store::NAME.replace("{u}", "o"),
    )))
    .bind(user)
    .fetch_all(pool)
    .await?;
    let groups: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT g.name, COUNT(*) FROM ({unread}) u JOIN messenger.groups g ON g.id = u.group_id \
         WHERE strpos(u.content, '<@' || $1::text || '>') > 0 OR strpos(u.content, '<@everyone>') > 0 \
            OR EXISTS (SELECT 1 FROM messenger.messages r WHERE r.group_id = u.group_id AND r.number = u.replied_to AND r.sender = $1) \
         GROUP BY g.id ORDER BY MAX(u.created_at) DESC"
    )))
    .bind(user)
    .fetch_all(pool)
    .await?;
    Ok(Unread { total, direct, groups })
}

/// The line that says who wrote `sent`, where, and what it says, its
/// mentions as names, cut at [`PREVIEW`] characters: rule 4.
async fn preview(pool: &PgPool, sent: &Sent) -> Result<String, Failure> {
    let (mentioned, _) = mentions::of(&sent.content);
    let ids: Vec<i32> = mentioned.into_iter().chain([sent.sender]).collect();
    let names: HashMap<i32, String> = sqlx::query_as::<_, (i32, String)>(AssertSqlSafe(format!("SELECT u.id, {} FROM messenger.users u WHERE u.id = ANY($1)", store::NAME.replace("{u}", "u"))))
        .bind(&ids)
        .fetch_all(pool)
        .await?
        .into_iter()
        .collect();
    let name = |user: i32| names.get(&user).cloned().unwrap_or_else(|| "someone who has left".to_string());
    let group: Option<String> = match sent.group {
        Some(group) => sqlx::query_scalar("SELECT name FROM messenger.groups WHERE id = $1").bind(group).fetch_optional(pool).await?,
        None => None,
    };
    let said = cut(&mentions::shown(&sent.content, name));
    let from = cell(&name(sent.sender));
    Ok(match (sent.group, group) {
        (None, _) => format!("**{from}** sent you a message:\n\n> {said}"),
        (Some(_), Some(group)) => format!("**{from}** in **{}**:\n\n> {said}", cell(&group)),
        (Some(_), None) => format!("**{from}** in a group:\n\n> {said}"),
    })
}

/// Text on one line, at most [`PREVIEW`] characters, and `…` where it
/// was longer.
fn cut(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= PREVIEW {
        return line;
    }
    let mut kept: String = line.chars().take(PREVIEW).collect();
    kept.truncate(kept.trim_end().len());
    kept.push('…');
    kept
}

/// A name, safe in a markdown table and in bold.
fn cell(text: &str) -> String {
    text.replace('\\', "\\\\").replace('|', "\\|").replace('*', "\\*")
}

/// The request: rule 4.
fn text(preview: &str, unread: &Unread, link: Option<&str>) -> String {
    let noun = if unread.total == 1 { "message" } else { "messages" };
    let place = link.map_or_else(|| "open Messenger".to_string(), |link| format!("[open Messenger]({link})"));
    let mut text = format!("{preview}\n\nYou have **{}** unread {noun} in Messenger: {place}.", unread.total);
    if !unread.direct.is_empty() || !unread.groups.is_empty() {
        text.push_str("\n\n| Conversation | Unread |\n|---|---|");
        for (name, count) in &unread.direct {
            text.push_str(&format!("\n| {} | {count} |", cell(name)));
        }
        for (name, count) in &unread.groups {
            text.push_str(&format!("\n| {} (mentions and replies to you) | {count} |", cell(name)));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_user_is_connected_until_its_last_stream_ends() {
        let state = Arc::new(State::default());
        let one = Asks::connected(&state, 1).await;
        let two = Asks::connected(&state, 1).await;
        assert!(state.asks.is_connected(1).await && !state.asks.is_connected(2).await);
        drop(one);
        assert!(state.asks.is_connected(1).await);
        drop(two);
        assert!(!state.asks.is_connected(1).await);
        let _again = Asks::connected(&state, 1).await;
        assert!(state.asks.is_connected(1).await);
    }

    #[test]
    fn a_long_message_is_cut_on_one_line() {
        assert_eq!(cut("hello\n\n  there"), "hello there");
        let long = "word ".repeat(100);
        let cut = cut(&long);
        assert!(cut.ends_with("word…") && cut.chars().count() <= PREVIEW + 1, "{cut}");
    }

    #[test]
    fn the_request_is_a_preview_a_total_and_a_table() {
        let unread = Unread { total: 5, direct: vec![("Ana | B".to_string(), 3)], groups: vec![("ops".to_string(), 1)] };
        assert_eq!(
            text("**Ana** sent you a message:\n\n> hi", &unread, Some("diverge://tools/77aa/frontend")),
            "**Ana** sent you a message:\n\n> hi\n\nYou have **5** unread messages in Messenger: [open Messenger](diverge://tools/77aa/frontend).\n\n\
             | Conversation | Unread |\n|---|---|\n| Ana \\| B | 3 |\n| ops (mentions and replies to you) | 1 |"
        );
        assert_eq!(text("p", &Unread { total: 1, ..Unread::default() }, None), "p\n\nYou have **1** unread message in Messenger: open Messenger.");
    }
}
