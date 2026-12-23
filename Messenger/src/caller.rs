//! Who is calling: the agent, the account's agent or the account the
//! civilization attested.

use std::fmt;

use diverge_sdk::shared::Identity;
use axum::http::HeaderMap;
use diverge_sdk::shared::mcp::attestation::{self, AccountAgent, Caller};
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

/// An agent an account holds: the account, and the agent by the four
/// members its civilization states, which are the account's word.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Held {
    /// The account that holds it.
    pub account: Identity,
    /// The agent: its civilization, and its template and index there.
    pub agent: AccountAgent,
}

/// A user, as the civilization names it: an agent that has Messenger, an
/// agent an account holds with Messenger attached, or an account
/// allowed to use it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Who {
    /// An agent, calling from its container or as itself through
    /// `agents connect`.
    Agent(Agent),
    /// An agent an account holds, calling through a `tools connect` for
    /// it.
    AccountAgent(Held),
    /// An account, on the page or through the API.
    Account(Identity),
}

impl fmt::Display for Who {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Who::Agent(agent) => write!(f, "the agent {} of the template {}", agent.index, agent.template),
            Who::AccountAgent(held) => write!(f, "the agent {} of the template {} of the civilization {}, held by the account {}", held.agent.index, held.agent.template, held.agent.civilization(), held.account),
            Who::Account(identity) => write!(f, "the account {identity}"),
        }
    }
}

/// The caller of a request, from its `_meta`: the agent or account the
/// civilization attested, never what the request says of itself. A tool is
/// refused: it uses Messenger through an agent, as that agent.
pub fn caller(meta: &MetaObject) -> Result<Who, Failure> {
    who(attestation::request(meta).map_err(|error| Failure::Caller(error.to_string()))?)
}

/// The caller of a frontend request, from its `diverge.network` header:
/// the civilization sets it on every request, in place of any the browser
/// sent, so it is never what the page says of itself. A request with
/// none, or with one that is not a caller, is refused.
pub fn from_headers(headers: &HeaderMap) -> Result<Who, Failure> {
    let value = headers.get(diverge_sdk::shared::mcp::KEY).ok_or_else(|| Failure::Caller("the request has no caller: open Messenger from Diverge".to_string()))?;
    let value = value.to_str().map_err(|error| Failure::Caller(format!("the caller could not be read: {error}")))?;
    who(serde_json::from_str(value).map_err(|error| Failure::Caller(format!("the caller could not be read: {error}")))?)
}

/// The user an attested caller is.
fn who(caller: Caller) -> Result<Who, Failure> {
    match caller {
        Caller::Agent(agent) => Ok(Who::Agent(Agent { template: agent.key.template, index: agent.key.index as i64 })),
        Caller::Client { identity, agent: Some(agent), .. } => Ok(Who::AccountAgent(Held { account: identity, agent })),
        Caller::Client { identity, agent: None, .. } => Ok(Who::Account(identity)),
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
    fn an_accounts_agent_is_a_user_of_its_own() {
        let who = attested(json!({"kind": "client", "identity": {"issuer": "https://identity.diverge.network", "subject": "ronald.civilization-b"}, "scope": "00000000-0000-4000-8000-000000000000", "agent": {"civilization_issuer": "https://identity.diverge.network", "civilization_subject": "ronald.civilization-b", "template": "9f2c", "index": 4}}));
        let Ok(Who::AccountAgent(held)) = who else { panic!("{who:?}") };
        assert_eq!((held.account.subject.as_str(), held.agent.template.as_str(), held.agent.index), ("ronald.civilization-b", "9f2c", 4));
    }

    #[test]
    fn the_public_is_refused() {
        assert!(matches!(attested(json!({"kind": "public", "scope": "00000000-0000-4000-8000-000000000000"})), Err(Failure::Caller(_))));
    }

    fn headed(value: Option<&str>) -> Result<Who, Failure> {
        let mut headers = HeaderMap::new();
        if let Some(value) = value {
            headers.insert(diverge_sdk::shared::mcp::KEY, value.parse().expect("a header value"));
        }
        from_headers(&headers)
    }

    #[test]
    fn a_frontend_caller_is_read_from_its_header() {
        let who = headed(Some(r#"{"kind":"client","identity":{"issuer":"https://identity.diverge.network","subject":"ronald.admin"},"scope":"00000000-0000-4000-8000-000000000000"}"#));
        assert_eq!(who.ok(), Some(Who::Account(Identity { issuer: "https://identity.diverge.network".to_string(), subject: "ronald.admin".to_string() })));
    }

    #[test]
    fn a_frontend_request_with_no_caller_or_another_is_refused() {
        assert!(matches!(headed(None), Err(Failure::Caller(_))));
        assert!(matches!(headed(Some("ronald.admin")), Err(Failure::Caller(_))));
        assert!(matches!(headed(Some(r#"{"kind":"public","scope":"00000000-0000-4000-8000-000000000000"}"#)), Err(Failure::Caller(_))));
    }
}
