//! The daemon, as Messenger reaches it: the agents attached to it,
//! their images' digests, and the notifications it sends them.
//!
//! Nothing is held open. Messenger's own record is read once; the
//! templates' list is read to its `listed` and cancelled, and asked
//! only for templates Messenger has no digest of yet.

use std::collections::{BTreeSet, HashMap};

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::daemon::endpoints::agents::{message, templates};
use diverge_sdk::daemon::reference;
use diverge_sdk::daemon::endpoints::dependency_tools;
use diverge_sdk::wire::client::handle::Handle;
use futures_util::StreamExt as _;
use rmcp::model::ContentBlock;
use tokio::sync::Mutex;

use crate::caller::Agent;
use crate::failure::Failure;
use crate::register;

/// The connection to the daemon: dialled on first use, kept, and
/// dialled again when an ask finds it gone.
#[derive(Default)]
pub struct Daemon {
    handle: Mutex<Option<Handle>>,
}

impl Daemon {
    /// The handle held, or a new one dialled.
    async fn handle(&self, client: &Client) -> Result<Handle, Failure> {
        let mut held = self.handle.lock().await;
        if let Some(handle) = held.as_ref() {
            return Ok(handle.clone());
        }
        let handle = client.daemon().await.map_err(|error| Failure::Daemon(error.to_string()))?;
        *held = Some(handle.clone());
        Ok(handle)
    }

    /// Forget the held connection, so the next ask dials again.
    async fn forget(&self) {
        *self.handle.lock().await = None;
    }

    /// Every agent attached to Messenger, with its digest. An agent
    /// Every agent attached to Messenger, from its own record: one
    /// read.
    pub async fn attached(&self, client: &Client, registered: &Request) -> Result<Vec<Agent>, Failure> {
        let handle = self.handle(client).await?;
        let outcome = agents(&handle, registered).await;
        if outcome.is_err() {
            self.forget().await;
        }
        outcome
    }

    /// Send the agent `text` as a chat message, unwatched: `Ok` once
    /// the daemon says its program has it, which may be a whole start
    /// away. Anything else is the failure, said.
    pub async fn message(&self, client: &Client, agent: reference::Agent, text: &str) -> Result<(), Failure> {
        let handle = self.handle(client).await?;
        let request = message::client::request::Frame { agent, message: message::client::request::Message::Chat { content: vec![ContentBlock::text(text)] }, watch: None, relay: None };
        match message::client::execute::execute(&handle, &request).await {
            Ok(message::server::response::Frame::Delivered) => Ok(()),
            Ok(message::server::response::Frame::Forbidden) => Err(Failure::Daemon("the daemon does not let Messenger message that agent".to_string())),
            Ok(message::server::response::Frame::Error(error)) => Err(Failure::Daemon(error.0.to_string())),
            Ok(message::server::response::Frame::NoChat) => Err(Failure::Daemon("the agent's image takes no chat message".to_string())),
            Ok(other) => Err(Failure::Daemon(format!("the message was not delivered: {other:?}"))),
            Err(error) => {
                self.forget().await;
                Err(Failure::Daemon(error.to_string()))
            }
        }
    }

    /// The image digest of each template named, by id: one list, read
    /// to its end. A template the daemon does not show has none.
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

/// The agents attached to Messenger, from its own record.
async fn agents(handle: &Handle, registered: &Request) -> Result<Vec<Agent>, Failure> {
    let request = dependency_tools::get::client::request::Frame { dependency: register::own(registered), arguments: false, relay: None };
    match dependency_tools::get::client::execute::execute(handle, &request).await {
        Ok(dependency_tools::get::server::response::Frame::Found(found)) => Ok(found.agents.into_iter().map(|attached| Agent { template: attached.agent.template, index: attached.agent.index as i64 }).collect()),
        Ok(dependency_tools::get::server::response::Frame::NotFound) => Err(Failure::Daemon("the daemon has no record of Messenger".to_string())),
        Ok(dependency_tools::get::server::response::Frame::Forbidden) => Err(Failure::Daemon("the daemon does not let Messenger read its own record".to_string())),
        Ok(dependency_tools::get::server::response::Frame::Error(error)) => Err(Failure::Daemon(error.0.to_string())),
        Err(error) => Err(Failure::Daemon(error.to_string())),
    }
}

/// The image digest of each template listed, by id.
async fn digests(handle: &Handle, ids: Vec<String>) -> Result<HashMap<String, String>, Failure> {
    let request = templates::list::client::request::Frame { filter: templates::list::client::request::Filter { ids, ..Default::default() }, arguments: false, count: None, relay: None };
    let (mut stream, cancel) = templates::list::client::execute::execute(handle, &request).await.map_err(|error| Failure::Daemon(error.to_string()))?;
    let mut digests = HashMap::new();
    let outcome = loop {
        match stream.next().await {
            Some(Ok(templates::list::server::response::Frame::Added(listed))) => {
                digests.insert(listed.id, listed.template.image.digest);
            }
            Some(Ok(templates::list::server::response::Frame::Listed)) => break Ok(digests),
            Some(Ok(templates::list::server::response::Frame::Forbidden)) => break Err(Failure::Daemon("the daemon does not let Messenger list its agents' templates".to_string())),
            Some(Ok(templates::list::server::response::Frame::Error(error))) => break Err(Failure::Daemon(error.0.to_string())),
            Some(Ok(templates::list::server::response::Frame::Changed(_) | templates::list::server::response::Frame::Removed(_))) => {}
            Some(Err(error)) => break Err(Failure::Daemon(error.to_string())),
            None => break Err(Failure::Daemon("the list of templates ended before it was whole".to_string())),
        }
    };
    let _ = cancel.cancel().await;
    outcome
}
