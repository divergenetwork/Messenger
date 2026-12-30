//! The frontend: a page a person opens to use Messenger, and what it
//! asks of the program.
//!
//! The rules:
//!
//! 1. **The caller is the civilization's to say, on every request**: the
//!    header `diverge.network`, which the civilization sets in place of any
//!    the browser sent ([`caller::from_headers`]). The page says nothing
//!    of who it is, and nothing it sends is read for it.
//! 2. **The page is static**: three files, the same for everyone, with
//!    no one's data in them. Everything a person sees is read by the
//!    page, as that person.
//! 3. **A call is a tool, run as an MCP call is**
//!    ([`messenger::serve`]): `POST /frontend/call/<tool>` with the
//!    tool's arguments as a JSON object, answered with the tool's
//!    result, or `{"error": …}` in Messenger's own words. So the page can
//!    do exactly what the person's MCP calls can, by the same rules.
//! 4. **A call's body is JSON, said so**: `Content-Type:
//!    application/json`, which no other site's page can send without
//!    the browser asking first.
//! 5. **The stream** (`GET /frontend/events`) is the caller's for as
//!    long as it is open: `hello` with their `users_id`, then every
//!    change that concerns them ([`live::for_me`]), named and with what
//!    changed, never what it now holds. A comment every
//!    [`HEARTBEAT`] finds a page that has gone, so that the stream ends
//!    and no longer holds Messenger up.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use rmcp::model::{CallToolResult, JsonObject};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::caller::{self, Who};
use crate::failure::Failure;
use crate::live::{self, Event};
use crate::asks::Asks;
use crate::messenger::{self, State as Shared};
use crate::{register, tools};

/// The page.
const PAGE: &str = include_str!("page.html");
/// Its script.
const SCRIPT: &str = include_str!("app.js");
/// Its styles.
const STYLES: &str = include_str!("app.css");

/// How often an open stream says it is open: rule 5.
const HEARTBEAT: Duration = Duration::from_secs(15);

/// The frontend's routes.
pub fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/frontend", get(|| async { Redirect::permanent("/frontend/") }))
        .route("/frontend/", get(|| async { ([(header::CACHE_CONTROL, "no-store")], Html(PAGE)) }))
        .route("/frontend/app.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], SCRIPT) }))
        .route("/frontend/app.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], STYLES) }))
        .route("/frontend/call/{tool}", post(call))
        .route("/frontend/events", get(events))
}

/// A failure as the page is answered it.
fn failed(failure: &Failure) -> Response {
    let status = match failure {
        Failure::Caller(_) | Failure::Unlisted(_) => StatusCode::FORBIDDEN,
        Failure::Parameters(_) | Failure::Refused(_) | Failure::Query(_) => StatusCode::BAD_REQUEST,
        Failure::Unregistered | Failure::Civilization(_) | Failure::Unauthorized(_) | Failure::Store(_) => StatusCode::SERVICE_UNAVAILABLE,
    };
    (status, [(header::CACHE_CONTROL, "no-store")], axum::Json(json!({ "error": failure.to_string() }))).into_response()
}

/// What a tool's result is to the page: its structured result, or, for
/// a tool that answers in text, `{"text": …}`.
fn answer(result: CallToolResult) -> Value {
    if let Some(structured) = result.structured_content {
        return structured;
    }
    let content = serde_json::to_value(&result.content).unwrap_or(Value::Null);
    let text: Vec<&str> = content.as_array().into_iter().flatten().filter_map(|block| block.get("text").and_then(Value::as_str)).collect();
    json!({ "text": text.join("\n") })
}

/// Rules 3 and 4.
async fn call(State(state): State<Arc<Shared>>, Path(tool): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    let json = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("application/json"));
    if !json {
        return (StatusCode::UNSUPPORTED_MEDIA_TYPE, axum::Json(json!({ "error": "a call's body is JSON, sent with `Content-Type: application/json`" }))).into_response();
    }
    let who = match caller::from_headers(&headers) {
        Ok(who) => who,
        Err(failure) => return failed(&failure),
    };
    if !tools::NAMES.contains(&tool.as_str()) {
        return (StatusCode::NOT_FOUND, axum::Json(json!({ "error": format!("Messenger has no tool named {tool}") }))).into_response();
    }
    let arguments: JsonObject = if body.is_empty() {
        JsonObject::new()
    } else {
        match serde_json::from_slice(&body) {
            Ok(arguments) => arguments,
            Err(error) => return failed(&Failure::Parameters(format!("the arguments are not a JSON object: {error}"))),
        }
    };
    match messenger::serve(&state, &who, &tool, arguments).await {
        Ok(result) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(answer(result))).into_response(),
        Err(failure) => failed(&failure),
    }
}

/// One event, as the stream says it.
fn frame(name: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {name}\ndata: {data}\n\n"))
}

/// The caller's `users_id`, for the stream.
async fn me(state: &Arc<Shared>, who: &Who) -> Result<i32, Failure> {
    let registered = register::registered().ok_or(Failure::Unregistered)?;
    state.sync.me(state, registered, who).await
}

/// Rule 5.
async fn events(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let me = match caller::from_headers(&headers) {
        Ok(who) => match me(&state, &who).await {
            Ok(me) => me,
            Err(failure) => return failed(&failure),
        },
        Err(failure) => return failed(&failure),
    };
    // Heard from before `hello`, so that nothing after it is missed.
    let mut heard = state.live.hear();
    let (sent, taken) = mpsc::channel::<Bytes>(16);
    // The person is connected while the stream is open: no request is made of them.
    let connected = Asks::connected(&state, me).await;
    tokio::spawn(async move {
        let _connected = connected;
        if sent.send(frame("hello", &json!({ "users_id": me }))).await.is_err() {
            return;
        }
        let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
        loop {
            let piece = tokio::select! {
                change = heard.recv() => match change {
                    Ok(change) => match live::for_me(&change, me) {
                        Some(event) => frame(event.name(), &event.data()),
                        None => continue,
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => frame(Event::Resync.name(), &Event::Resync.data()),
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                _ = beat.tick() => Bytes::from_static(b": live\n\n"),
                () = sent.closed() => return,
            };
            if sent.send(piece).await.is_err() {
                return;
            }
        }
    });
    let stream = futures_util::stream::unfold(taken, |mut taken| async move { taken.recv().await.map(|piece| (Ok::<_, Infallible>(piece), taken)) });
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
