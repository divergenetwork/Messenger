//! Who is calling: the agent the daemon attested.

use diverge_sdk::shared::mcp::attestation::{self, Caller};
use rmcp::model::MetaObject;

use crate::failure::Failure;

/// An agent, by its template and its index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// Its template, by id.
    pub template: String,
    /// Its index among its template's agents.
    pub index: i64,
}

/// The caller of a request, from its `_meta`: the agent the daemon
/// attested, never what the request says of itself. Anything else is
/// refused: Messenger serves agents.
pub fn caller(meta: &MetaObject) -> Result<Agent, Failure> {
    match attestation::request(meta) {
        Ok(Caller::Agent(agent)) => Ok(Agent { template: agent.key.template, index: agent.key.index as i64 }),
        Ok(Caller::Client { identity, .. }) => Err(Failure::Caller(format!("{identity} is a client over a connect, not an agent"))),
        Ok(Caller::Tool { .. }) => Err(Failure::Caller("a tool over a connect, not an agent".to_string())),
        Ok(Caller::Public { .. }) => Err(Failure::Caller("the public over a connect, not an agent".to_string())),
        Err(error) => Err(Failure::Caller(error.to_string())),
    }
}
