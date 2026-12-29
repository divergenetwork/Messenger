//! The civilization, as Messenger reaches it: its users, the agents'
//! images' digests, and the notifications it sends agents.
//!
//! Nothing is held open. Messenger's own record is read once; every
//! list is read to its `listed` and cancelled. The templates' list is
//! asked only for templates Messenger has no digest of yet.

use std::collections::{BTreeSet, HashMap};

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::civilization::endpoints::agents::{message, templates};
use diverge_sdk::civilization::client::Cancel;
use diverge_sdk::civilization::endpoints::{accounts, requests, tools};
use diverge_sdk::civilization::reference;
use diverge_sdk::shared::Identity;
use diverge_sdk::wire::client::handle::Handle;
use futures_util::StreamExt as _;
use rmcp::model::ContentBlock;
use tokio::sync::Mutex;

use crate::caller::Agent;
use crate::eligible;
use crate::failure::Failure;
use crate::register;

/// Messenger's users, as one read of the civilization finds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Users {
    /// Every agent that has Messenger.
    pub agents: BTreeSet<Agent>,
    /// Every account that takes part: see [`eligible`].
    pub accounts: BTreeSet<Identity>,
}

/// Why Messenger makes a request, as every one it makes says.
fn because(why: &str) -> Option<String> {
    Some(why.to_string())
}

/// The connection to the civilization: dialled on first use, kept, and
/// dialled again when an ask finds it gone.
#[derive(Default)]
pub struct Civilization {
    handle: Mutex<Option<Handle>>,
}

impl Civilization {
    /// The handle held, or a new one dialled.
    async fn handle(&self, client: &Client) -> Result<Handle, Failure> {
        let mut held = self.handle.lock().await;
        if let Some(handle) = held.as_ref() {
            return Ok(handle.clone());
        }
        let handle = client.civilization().await.map_err(|error| Failure::Civilization(error.to_string()))?;
        *held = Some(handle.clone());
        Ok(handle)
    }

    /// Forget the held connection, so the next ask dials again.
    async fn forget(&self) {
        *self.handle.lock().await = None;
    }

    /// Messenger's users: its own record and the accounts, read at
    /// once. Either failing fails the whole.
    pub async fn users(&self, client: &Client, registered: &Request) -> Result<Users, Failure> {
        let handle = self.handle(client).await?;
        let outcome = users(&handle, registered).await;
        if outcome.is_err() {
            self.forget().await;
        }
        outcome
    }

    /// Send the agent `text` as a chat message, unwatched: `Ok` once
    /// the civilization says its program has it, which may be a whole start
    /// away. Anything else is the failure, said.
    pub async fn message(&self, client: &Client, agent: reference::Agent, text: &str) -> Result<(), Failure> {
        let handle = self.handle(client).await?;
        let request = message::client::request::Frame { agent, message: message::client::request::Message::Chat { content: vec![ContentBlock::text(text)] }, watch: None, justification: because("Telling an agent that it has unread messages in Messenger"), relay: None };
        match message::client::execute::execute(&handle, &request).await {
            Ok(answer) => delivered(answer),
            Err(error) => {
                self.forget().await;
                Err(Failure::Civilization(error.to_string()))
            }
        }
    }

    /// Make a request of `account` that takes no answer, and keep it
    /// open: what it says, and what withdraws it. Asked again once on a
    /// connection dialled anew.
    pub async fn ask(&self, client: &Client, account: Identity, text: &str) -> Result<(requests::create::client::execute::ExecuteStream, Cancel), Failure> {
        let request = requests::create::client::request::Frame {
            request: vec![ContentBlock::text(text)],
            respondable: false,
            to: requests::create::client::request::To::Only(requests::create::client::request::Only { accounts: vec![account], ..Default::default() }),
            justification: because("Telling an account that it has unread messages in Messenger"),
            relay: None,
        };
        let handle = self.handle(client).await?;
        if let Ok(opened) = requests::create::client::execute::execute(&handle, &request).await {
            return Ok(opened);
        }
        self.forget().await;
        let handle = self.handle(client).await?;
        requests::create::client::execute::execute(&handle, &request).await.map_err(|error| {
            Failure::Civilization(error.to_string())
        })
    }

    /// The image digest of each template named, by id: one list, read
    /// to its end. A template the civilization does not show has none.
    pub async fn digests(&self, client: &Client, ids: BTreeSet<String>) -> Result<HashMap<String, String>, Failure> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let handle = self.handle(client).await?;
        let outcome = digests(&handle, ids.into_iter().collect()).await;
        if outcome.is_err() {
            self.forget().await;
        }
        outcome
    }
}

/// Messenger's users: the agents its own record lists, and the accounts
/// [`eligible`] says are.
async fn users(handle: &Handle, registered: &Request) -> Result<Users, Failure> {
    let (messenger, accounts) = tokio::try_join!(own(handle, registered), accounts(handle))?;
    let agents = messenger.agents.into_iter().map(|agent| Agent { template: agent.template, index: agent.index as i64 }).collect();
    Ok(Users { agents, accounts })
}

/// A request the civilization did not authorize: what it was for, and
/// what was said of it, if anything was.
fn unauthorized(what: &str, why: Option<String>) -> Failure {
    let why = why.map(|why| format!(": {why}")).unwrap_or_default();
    Failure::Unauthorized(format!("the authorizer of Messenger's template does not let it {what}{why}"))
}

/// A request the authorizer gave no answer to: a failure, and no refusal.
fn unanswered(what: &str, error: &str) -> Failure {
    Failure::Civilization(format!("the authorizer of Messenger's template gave no answer to whether it may {what}: {error}"))
}

/// Whether a message was delivered to an agent, by the civilization's
/// answer.
fn delivered(answer: message::server::response::Frame) -> Result<(), Failure> {
    use message::server::response::Frame;
    match answer {
        Frame::Delivered => Ok(()),
        Frame::Unauthorized => Err(unauthorized("message that agent", None)),
        Frame::UnauthorizedWithMessage(why) => Err(unauthorized("message that agent", Some(why))),
        Frame::UnauthorizedWithError(error) => Err(unanswered("message that agent", &error.0.to_string())),
        Frame::Error(error) => Err(Failure::Civilization(error.0.to_string())),
        Frame::NoChat => Err(Failure::Civilization("the agent's image takes no chat message".to_string())),
        other => Err(Failure::Civilization(format!("the message was not delivered: {other:?}"))),
    }
}

/// Messenger's own record.
async fn own(handle: &Handle, registered: &Request) -> Result<tools::list::server::response::Listed, Failure> {
    let request = tools::get::client::request::Frame { tool: register::own(registered), arguments: false, justification: because("Reading which agents have Messenger, since those take part in it"), relay: None };
    match tools::get::client::execute::execute(handle, &request).await {
        Ok(tools::get::server::response::Frame::Found(found)) => Ok(found),
        Ok(tools::get::server::response::Frame::NotFound) => Err(Failure::Civilization("the civilization has no record of Messenger".to_string())),
        Ok(tools::get::server::response::Frame::Unauthorized) => Err(unauthorized("read its own record", None)),
        Ok(tools::get::server::response::Frame::UnauthorizedWithMessage(why)) => Err(unauthorized("read its own record", Some(why))),
        Ok(tools::get::server::response::Frame::UnauthorizedWithError(error)) => Err(unanswered("read its own record", &error.0.to_string())),
        Ok(tools::get::server::response::Frame::Error(error)) => Err(Failure::Civilization(error.0.to_string())),
        Err(error) => Err(Failure::Civilization(error.to_string())),
    }
}

/// Every account that is one of Messenger's users.
async fn accounts(handle: &Handle) -> Result<BTreeSet<Identity>, Failure> {
    use accounts::list::server::response::Frame;
    let request = accounts::list::client::request::Frame { justification: because("Finding the accounts that take part in Messenger"), ..Default::default() };
    let (mut stream, cancel) = accounts::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Civilization(error.to_string()))?;
    let mut users = BTreeSet::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(Frame::Added(account))) => {
                if eligible::uses(&account) {
                    users.insert(account.identity);
                }
            }
            Some(Ok(Frame::Listed)) => break Ok(users),
            Some(Ok(Frame::Unauthorized)) => break Err(unauthorized("list the accounts", None)),
            Some(Ok(Frame::UnauthorizedWithMessage(why))) => break Err(unauthorized("list the accounts", Some(why))),
            Some(Ok(Frame::UnauthorizedWithError(error))) => break Err(unanswered("list the accounts", &error.0.to_string())),
            Some(Ok(Frame::Error(error))) => break Err(Failure::Civilization(error.0.to_string())),
            Some(Ok(Frame::Changed(_) | Frame::Removed(_))) => {}
            Some(Err(error)) => break Err(Failure::Civilization(error.to_string())),
            None => break Err(Failure::Civilization("the list of accounts ended before it was whole".to_string())),
        }
    };
    let _ = cancel.cancel().await;
    outcome
}

/// The image digest of each template listed, by id.
async fn digests(handle: &Handle, ids: Vec<String>) -> Result<HashMap<String, String>, Failure> {
    let request = templates::list::client::request::Frame { filter: templates::list::client::request::Filter { ids, ..Default::default() }, arguments: false, count: None, justification: because("Reading which images the agents in Messenger run, which it shows to everyone in it"), relay: None };
    let (mut stream, cancel) = templates::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Civilization(error.to_string()))?;
    let mut digests = HashMap::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(templates::list::server::response::Frame::Added(listed))) => {
                digests.insert(listed.id, listed.template.image.digest);
            }
            Some(Ok(templates::list::server::response::Frame::Listed)) => break Ok(digests),
            Some(Ok(templates::list::server::response::Frame::Unauthorized)) => break Err(unauthorized("list its agents' templates", None)),
            Some(Ok(templates::list::server::response::Frame::UnauthorizedWithMessage(why))) => break Err(unauthorized("list its agents' templates", Some(why))),
            Some(Ok(templates::list::server::response::Frame::UnauthorizedWithError(error))) => break Err(unanswered("list its agents' templates", &error.0.to_string())),
            Some(Ok(templates::list::server::response::Frame::Error(error))) => break Err(Failure::Civilization(error.0.to_string())),
            Some(Ok(templates::list::server::response::Frame::Changed(_) | templates::list::server::response::Frame::Removed(_))) => {}
            Some(Err(error)) => break Err(Failure::Civilization(error.to_string())),
            None => break Err(Failure::Civilization("the list of templates ended before it was whole".to_string())),
        }
    };
    let _ = cancel.cancel().await;
    outcome
}

#[cfg(test)]
mod tests {
    use message::server::response::Frame;

    use super::*;

    #[test]
    fn a_clean_refusal_is_told_from_a_failure() {
        assert!(delivered(Frame::Delivered).is_ok());
        assert!(matches!(delivered(Frame::Unauthorized), Err(Failure::Unauthorized(_))));
        assert!(matches!(delivered(Frame::UnauthorizedWithMessage("not you".into())), Err(Failure::Unauthorized(why)) if why.contains("not you")));
        let error = serde_json::from_value(serde_json::json!("down")).expect("an error");
        assert!(matches!(delivered(Frame::UnauthorizedWithError(error)), Err(Failure::Civilization(why)) if why.contains("down")));
    }
}
