//! Who is calling: the agent or the account the daemon attested.

use std::fmt;

use diverge_sdk::shared::Identity;
use diverge_sdk::shared::mcp::attestation::{self, Caller};
use rmcp::model::MetaObject;

use crate::failure::Failure;

/// An agent, by its template and its index.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Agent {
    /// Its template, by id.
    pub template: String,
    /// Its index among its template's agents.
    pub index: i64,
}

/// A user, as the daemon names it: an agent that has Messenger, or an
/// account allowed to use it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Who {
    /// An agent, calling from its container or as itself through
    /// `agents connect`.
    Agent(Agent),
    /// An account, calling through `tools connect`.
    Account(Identity),
}

impl fmt::Display for Who {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Who::Agent(agent) => write!(f, "the agent {} of the template {}", agent.index, agent.template),
            Who::Account(identity) => write!(f, "the account {identity}"),
        }
    }
}

/// The caller of a request, from its `_meta`: the agent or account the
/// daemon attested, never what the request says of itself. A tool is
/// refused: it uses Messenger through an agent, as that agent.
pub fn caller(meta: &MetaObject) -> Result<Who, Failure> {
    who(attestation::request(meta).map_err(|error| Failure::Caller(error.to_string()))?)
}

/// The user an attested caller is.
fn who(caller: Caller) -> Result<Who, Failure> {
    match caller {
        Caller::Agent(agent) => Ok(Who::Agent(Agent { template: agent.key.template, index: agent.key.index as i64 })),
        Caller::Client { identity, .. } => Ok(Who::Account(identity)),
        Caller::Tool { .. } => Err(Failure::Caller("a tool is calling, and a tool uses Messenger only through an agent, with `agents connect`".to_string())),
        Caller::Public { .. } => Err(Failure::Caller("the public is calling, which Messenger never serves".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn attested(caller: serde_json::Value) -> Result<Who, Failure> {
        who(serde_json::from_value(caller).expect("the caller parses"))
    }

    #[test]
    fn an_account_is_its_identity() {
        let who = attested(json!({"kind": "client", "identity": {"issuer": "https://identity.diverge.network", "subject": "ronald.admin"}, "scope": "00000000-0000-4000-8000-000000000000"}));
        assert_eq!(who.ok(), Some(Who::Account(Identity { issuer: "https://identity.diverge.network".to_string(), subject: "ronald.admin".to_string() })));
    }

    #[test]
    fn the_public_is_refused() {
        assert!(matches!(attested(json!({"kind": "public", "scope": "00000000-0000-4000-8000-000000000000"})), Err(Failure::Caller(_))));
    }
}
