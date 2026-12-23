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
use diverge_sdk::civilization::endpoints::{accounts, requests, roles, tools};
use diverge_sdk::civilization::reference;
use diverge_sdk::shared::Identity;
use diverge_sdk::wire::client::handle::Handle;
use futures_util::StreamExt as _;
use rmcp::model::ContentBlock;
use tokio::sync::Mutex;

use crate::caller::{Agent, Held};
use crate::eligible;
use crate::failure::Failure;
use crate::register;

/// Messenger's users, as one read of the civilization finds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Users {
    /// Every agent that has Messenger.
    pub agents: BTreeSet<Agent>,
    /// Every agent an account holds with Messenger attached.
    pub account_agents: BTreeSet<Held>,
    /// Every account allowed to use it: each that holds a role whose
    /// grants make it a user, and each administrator.
    pub accounts: BTreeSet<Identity>,
}

/// Whom a message is for: an agent of this civilization's, or one an account
/// holds.
pub enum To {
    /// An agent of this civilization's.
    Here(reference::Agent),
    /// An agent an account holds.
    Held(Held),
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

    /// Messenger's users: its own record, the roles and the accounts,
    /// read at once. Any of the three failing fails the whole.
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
    /// away. Anything else is the failure, said. An agent of this
    /// civilization's is named by its template and index; one an account holds
    /// by its four members, beside the account.
    pub async fn message(&self, client: &Client, to: To, text: &str) -> Result<(), Failure> {
        let handle = self.handle(client).await?;
        let (agent, account) = match to {
            To::Here(agent) => (message::client::request::Recipient::Here(agent), None),
            To::Held(held) => (message::client::request::Recipient::Held(held.agent), Some(message::client::request::Account { identity: held.account })),
        };
        let request = message::client::request::Frame { agent, account, message: message::client::request::Message::Chat { content: vec![ContentBlock::text(text)] }, watch: None, relay: None };
        match message::client::execute::execute(&handle, &request).await {
            Ok(message::server::response::Frame::Delivered) => Ok(()),
            Ok(message::server::response::Frame::Forbidden) => Err(Failure::Civilization("the civilization does not let Messenger message that agent".to_string())),
            Ok(message::server::response::Frame::Error(error)) => Err(Failure::Civilization(error.0.to_string())),
            Ok(message::server::response::Frame::NoChat) => Err(Failure::Civilization("the agent's image takes no chat message".to_string())),
            Ok(message::server::response::Frame::NotConnected) => Err(Failure::Civilization("the agent's civilization holds no connect to Messenger for it now".to_string())),
            Ok(other) => Err(Failure::Civilization(format!("the message was not delivered: {other:?}"))),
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

/// Messenger's users: the agents its own record lists, the agents
/// accounts hold with it attached, the accounts holding a role whose
/// grants reach that record, and the administrators.
async fn users(handle: &Handle, registered: &Request) -> Result<Users, Failure> {
    let (messenger, held, roles, admins) = tokio::try_join!(own(handle, registered), held(handle, &registered.template), roles(handle), admins(handle))?;
    let agents = messenger.agents.iter().map(|attached| Agent { template: attached.agent.template.clone(), index: attached.agent.index as i64 }).collect();
    let mut accounts = admins;
    for role in roles {
        if eligible::reaches(&role.grants, &messenger) {
            accounts.extend(role.accounts);
        }
    }
    Ok(Users { agents, account_agents: held, accounts })
}

/// Every agent an account holds with Messenger, of `template`, attached.
async fn held(handle: &Handle, template: &str) -> Result<BTreeSet<Held>, Failure> {
    use accounts::agents::list::server::response::Frame;
    let request = accounts::agents::list::client::request::Frame {
        filter: accounts::agents::list::client::request::Filter { tools: vec![template.to_string()], ..Default::default() },
        count: None,
        relay: None,
    };
    let (mut stream, cancel) = accounts::agents::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Civilization(error.to_string()))?;
    let mut held = BTreeSet::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(Frame::Added(agent))) => {
                held.insert(Held { account: agent.identity, agent: agent.agent });
            }
            Some(Ok(Frame::Listed)) => break Ok(held),
            Some(Ok(Frame::Forbidden)) => break Err(Failure::Civilization("the civilization does not let Messenger list the agents accounts hold".to_string())),
            Some(Ok(Frame::Error(error))) => break Err(Failure::Civilization(error.0.to_string())),
            Some(Ok(Frame::Changed(_) | Frame::Removed(_))) => {}
            Some(Err(error)) => break Err(Failure::Civilization(error.to_string())),
            None => break Err(Failure::Civilization("the list of the agents accounts hold ended before it was whole".to_string())),
        }
    };
    let _ = cancel.cancel().await;
    outcome
}

/// Messenger's own record.
async fn own(handle: &Handle, registered: &Request) -> Result<tools::list::server::response::Listed, Failure> {
    let request = tools::get::client::request::Frame { tool: register::own(registered), arguments: false, relay: None };
    match tools::get::client::execute::execute(handle, &request).await {
        Ok(tools::get::server::response::Frame::Found(found)) => Ok(found),
        Ok(tools::get::server::response::Frame::NotFound) => Err(Failure::Civilization("the civilization has no record of Messenger".to_string())),
        Ok(tools::get::server::response::Frame::Forbidden) => Err(Failure::Civilization("the civilization does not let Messenger read its own record".to_string())),
        Ok(tools::get::server::response::Frame::Error(error)) => Err(Failure::Civilization(error.0.to_string())),
        Err(error) => Err(Failure::Civilization(error.to_string())),
    }
}

/// Every role, with its grants and the accounts holding it.
async fn roles(handle: &Handle) -> Result<Vec<roles::list::server::response::Role>, Failure> {
    use roles::list::server::response::Frame;
    let request = roles::list::client::request::Frame::default();
    let (mut stream, cancel) = roles::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Civilization(error.to_string()))?;
    let mut roles = Vec::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(Frame::Added(role))) => roles.push(role),
            Some(Ok(Frame::Listed)) => break Ok(roles),
            Some(Ok(Frame::Forbidden)) => break Err(Failure::Civilization("the civilization does not let Messenger list the roles".to_string())),
            Some(Ok(Frame::Error(error))) => break Err(Failure::Civilization(error.0.to_string())),
            Some(Ok(Frame::Changed(_) | Frame::Removed(_))) => {}
            Some(Err(error)) => break Err(Failure::Civilization(error.to_string())),
            None => break Err(Failure::Civilization("the list of roles ended before it was whole".to_string())),
        }
    };
    let _ = cancel.cancel().await;
    outcome
}

/// Every administrator: an identity the civilization's configuration names
/// that no account is, which holds every grant.
async fn admins(handle: &Handle) -> Result<BTreeSet<Identity>, Failure> {
    use accounts::list::server::response::Frame;
    let request = accounts::list::client::request::Frame::default();
    let (mut stream, cancel) = accounts::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Civilization(error.to_string()))?;
    let mut admins = BTreeSet::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(Frame::Added(account))) => {
                if account.admin {
                    admins.insert(account.identity);
                }
            }
            Some(Ok(Frame::Listed)) => break Ok(admins),
            Some(Ok(Frame::Forbidden)) => break Err(Failure::Civilization("the civilization does not let Messenger list the accounts".to_string())),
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
    let request = templates::list::client::request::Frame { filter: templates::list::client::request::Filter { ids, ..Default::default() }, arguments: false, count: None, relay: None };
    let (mut stream, cancel) = templates::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Civilization(error.to_string()))?;
    let mut digests = HashMap::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(templates::list::server::response::Frame::Added(listed))) => {
                digests.insert(listed.id, listed.template.image.digest);
            }
            Some(Ok(templates::list::server::response::Frame::Listed)) => break Ok(digests),
            Some(Ok(templates::list::server::response::Frame::Forbidden)) => break Err(Failure::Civilization("the civilization does not let Messenger list its agents' templates".to_string())),
            Some(Ok(templates::list::server::response::Frame::Error(error))) => break Err(Failure::Civilization(error.0.to_string())),
            Some(Ok(templates::list::server::response::Frame::Changed(_) | templates::list::server::response::Frame::Removed(_))) => {}
            Some(Err(error)) => break Err(Failure::Civilization(error.to_string())),
            None => break Err(Failure::Civilization("the list of templates ended before it was whole".to_string())),
        }
    };
    let _ = cancel.cancel().await;
    outcome
}
