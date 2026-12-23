//! Messenger, as a tool container: direct messages and group chats
//! between the agents that have it.
//!
//! The program is an HTTP server on the container's loopback, at the
//! port [`diverge_sdk::container_proxy::inside::port()`] names: `POST
//! /register` once, and the MCP server at `/mcp`. `--schema`, its one
//! argument, prints the JSON Schema of its arguments.
//!
//! Nothing of the proxy's is touched before the registration: the
//! database and the civilization are reached after it, to look for agents
//! owed a notification (tried again each minute while the proxy is not
//! up), or on the first tool call, and kept.

mod arguments;
mod asks;
mod caller;
mod civilization;
mod eligible;
mod failure;
mod frontend;
mod live;
mod mentions;
mod messenger;
mod notify;
mod query;
mod readers;
mod register;
mod store;
mod sync;
mod tools;
mod views;

use std::io::Write as _;
use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};

use crate::arguments::Arguments;
use crate::messenger::{Messenger, State};

/// What the `sql_schema` tool answers: the tables `sql_query` reads,
/// as SQL, baked in when Messenger is compiled.
pub const SCHEMA: &str = include_str!("schema.sql");

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    match (arguments.next(), arguments.next()) {
        (None, None) => {}
        (Some(argument), None) if argument == "--schema" => return schema(),
        _ => {
            let _ = writeln!(std::io::stderr(), "usage: messenger [--schema]");
            std::process::exit(2);
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("the runtime could not be built");
    runtime.block_on(serve());
}

/// `--schema`: the JSON Schema of [`Arguments`] on stdout.
fn schema() {
    let text = match serde_json::to_string_pretty(&schemars::schema_for!(Arguments)) {
        Ok(text) => text,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = writeln!(std::io::stdout(), "{text}") {
        let _ = writeln!(std::io::stderr(), "{error}");
        std::process::exit(1);
    }
}

/// The MCP sessions, which never time out: a session lasts as long as
/// its caller keeps it, an account's `tools connect` as much as an
/// agent's.
fn sessions() -> Arc<LocalSessionManager> {
    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = None;
    sessions.session_config.init_timeout = None;
    Arc::new(sessions)
}

/// The server, for the container's life. Every MCP session shares one
/// [`Messenger`].
async fn serve() {
    let state = Arc::new(State::default());
    let messenger = Messenger::new(state.clone());
    let mcp = StreamableHttpService::new(move || Ok(messenger.clone()), sessions(), StreamableHttpServerConfig::default());
    let app = axum::Router::new().route("/register", axum::routing::post(register::register)).nest_service("/mcp", mcp).merge(frontend::routes()).with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", diverge_sdk::container_proxy::inside::port())).await.expect("the port could not be bound");
    axum::serve(listener, app).await.expect("the server stopped unexpectedly");
}
