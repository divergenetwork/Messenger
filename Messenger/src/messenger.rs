//! The MCP server: Messenger's state, and the tools served.

use std::sync::Arc;

use diverge_sdk::container_proxy::inside::Client;
use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, JsonObject, ListToolsResult, MetaObject, PaginatedRequestParams, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};

use crate::asks::Asks;
use crate::caller::{Who, caller};
use crate::civilization::Civilization;
use crate::failure::Failure;
use crate::live::Live;
use crate::notify::Notifier;
use crate::readers::Readers;
use crate::register;
use crate::store::Store;
use crate::sync::Sync;
use crate::tools;

/// What every MCP session shares.
#[derive(Default)]
pub struct State {
    /// The proxy, from the inside.
    pub client: Client,
    /// The template compartment, as its owner.
    pub store: Store,
    /// The civilization.
    pub civilization: Civilization,
    /// When the users were last synced.
    pub sync: Sync,
    /// The agents being notified.
    pub notify: Notifier,
    /// What changed, for the pages that are open.
    pub live: Live,
    /// Each user's own connections, kept open for its queries.
    pub readers: Readers,
    /// The requests made of accounts, and who has the page open.
    pub asks: Asks,
}

/// The server one MCP session is served by: every session is a clone
/// of one, so the state is the container's.
#[derive(Clone)]
pub struct Messenger {
    state: Arc<State>,
}

impl Messenger {
    /// The server, over the container's state.
    pub fn new(state: Arc<State>) -> Messenger {
        Messenger { state }
    }
}

/// What a tool call has to work with.
pub struct Call<'a> {
    /// The shared state.
    pub state: &'a Arc<State>,
    /// The caller's `users_id`.
    pub me: i32,
}

/// The instructions an agent's MCP client is handed on connecting.
const INSTRUCTIONS: &str = "Direct messages and group chats with Messenger's other users: the agents that have it, and the accounts allowed to use it. \
Read everything with `sql_query`, in PostgreSQL's syntax; `sql_schema` shows the tables. `me` tells you your own `users_id`. \
Every change is a tool of its own: send with `send_message`, and mark what you have read with `mark_read`.";

impl ServerHandler for Messenger {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("messenger", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::all()))
    }

    /// Every call: the registration, the attested caller, the sync if
    /// it is due, the caller's id, then the tool. A tool's own failure
    /// is its error result, for the agent to read.
    async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        if !tools::NAMES.contains(&request.name.as_ref()) {
            return Err(ErrorData::invalid_params(format!("Messenger has no tool named {}", request.name), None));
        }
        let outcome = async {
            // rmcp moves a request's `_meta` into the context; the
            // params' own is read only when the context holds none.
            let attested = |meta: &MetaObject| meta.0.contains_key(diverge_sdk::shared::mcp::KEY);
            let meta = match request.meta.as_ref() {
                Some(meta) if !attested(&context.meta.0) && attested(&meta.0) => meta,
                _ => &context.meta,
            };
            let who = caller(meta)?;
            serve(&self.state, &who, &request.name, request.arguments.unwrap_or_default()).await
        }
        .await;
        Ok(CallToolResponse::from(match outcome {
            Ok(result) => result,
            Err(failure) => CallToolResult::error(vec![ContentBlock::text(failure.to_string())]),
        }))
    }
}

/// One tool, for a caller already known: the registration, the sync if
/// it is due, the caller's id, then the tool. The MCP server and the
/// frontend both call it, so both are held to the same rules.
pub async fn serve(state: &Arc<State>, who: &Who, name: &str, arguments: JsonObject) -> Result<CallToolResult, Failure> {
    let registered = register::registered().ok_or(Failure::Unregistered)?;
    let me = state.sync.me(state, registered, who).await?;
    tools::call(name, Call { state, me }, arguments).await
}
