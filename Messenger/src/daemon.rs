//! The daemon, as Messenger reaches it: the agents attached to it, and
//! their images' digests.
//!
//! Nothing is held open. Messenger's own record is read once; the
//! templates' list is read to its `listed` and cancelled.

use std::collections::{BTreeSet, HashMap};

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::daemon::endpoints::agents::templates;
use diverge_sdk::daemon::endpoints::dependency_tools;
use diverge_sdk::wire::client::handle::Handle;
use futures_util::StreamExt as _;
use tokio::sync::Mutex;

use crate::caller::Agent;
use crate::failure::Failure;
use crate::register;

/// An attached agent, with its image's digest.
#[derive(Debug, Clone)]
pub struct Attached {
    /// The agent.
    pub agent: Agent,
    /// The digest of its template's image.
    pub digest: String,
}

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
    /// whose template the daemon does not show is left out.
    pub async fn attached(&self, client: &Client, registered: &Request) -> Result<Vec<Attached>, Failure> {
        let handle = self.handle(client).await?;
        let outcome = async {
            let agents = agents(&handle, registered).await?;
            let ids: BTreeSet<String> = agents.iter().map(|agent| agent.template.clone()).collect();
            let digests = if ids.is_empty() { HashMap::new() } else { digests(&handle, ids.into_iter().collect()).await? };
            Ok(agents
                .into_iter()
                .filter_map(|agent| {
                    let digest = digests.get(&agent.template).cloned();
                    if digest.is_none() {
                        eprintln!("the agent template {} is not shown to Messenger: its agents are left out", agent.template);
                    }
                    Some(Attached { agent, digest: digest? })
                })
                .collect())
        }
        .await;
        if matches!(outcome, Err(Failure::Daemon(_))) {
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
