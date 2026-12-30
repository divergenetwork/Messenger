//! `POST /register`: the registration, once. What Messenger may ask of
//! the civilization is not said in it: the `authorizer` of its template
//! decides each request.

use std::sync::Arc;

use axum::Json;
use axum::extract::State as Shared;
use axum::http::StatusCode;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::civilization::{key, reference};
use diverge_sdk::shared::containers::request::Which;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::arguments::Arguments;
use crate::messenger::State;
use crate::notify;

/// The one registration, whole: [`role_name`] computes a role's name
/// from it.
///
/// [`role_name`]: diverge_sdk::container_proxy::inside::role_name
static REGISTERED: OnceCell<Request> = OnceCell::const_new();

/// The registration, once it has happened.
pub fn registered() -> Option<&'static Request> {
    REGISTERED.get()
}

/// Messenger itself, as a request of the civilization names it.
pub fn own(registered: &Request) -> reference::Tool {
    reference::Tool { template: registered.template.clone(), owner: reference::Owner::Template }
}

/// A `400`, with its kind and why.
fn refused(kind: &str, error: &str) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({ "kind": kind, "error": error })))
}

/// `POST /register`: arguments that are not [`Arguments`] are `400`;
/// a registration that does not say the tool is its template's is
/// `400`, since the image's scope is `template`; a second is `409`;
/// otherwise `204`, and the agents owed a
/// notification are looked for: see [`notify::bootstrap`].
pub async fn register(Shared(state): Shared<Arc<State>>, Json(request): Json<Request>) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    serde_json::from_value::<Arguments>(request.arguments.clone()).map_err(|error| refused("arguments", &error.to_string()))?;
    let Which::Owner(key::Owner::Template) = request.which else {
        return Err(refused("owner", "Messenger is its template's, and this registration says otherwise"));
    };
    if REGISTERED.set(request).is_err() {
        return Err((StatusCode::CONFLICT, Json(json!({ "kind": "registered", "error": "Messenger is registered, and it never changes" }))));
    }
    tokio::spawn(notify::bootstrap(state.clone()));
    tokio::spawn(crate::asks::bootstrap(state));
    Ok(StatusCode::NO_CONTENT)
}
