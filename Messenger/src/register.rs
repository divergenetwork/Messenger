//! `POST /register`: the registration, once, and what Messenger asks
//! of the daemon.

use std::sync::{Arc, OnceLock};

use axum::Json;
use axum::extract::State as Shared;
use axum::http::StatusCode;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::container_proxy::inside::register::response::Response;
use diverge_sdk::daemon::{key, reference};
use diverge_sdk::shared::containers::request::Which;
use diverge_sdk::shared::permission::{Grant, agents, agents_templates, dependency_tools};
use serde_json::{Value, json};

use crate::arguments::Arguments;
use crate::messenger::State;
use crate::notify;

/// The one registration, whole: [`role_name`] computes a role's name
/// from it.
///
/// [`role_name`]: diverge_sdk::container_proxy::inside::role_name
static REGISTERED: OnceLock<Request> = OnceLock::new();

/// The registration, once it has happened.
pub fn registered() -> Option<&'static Request> {
    REGISTERED.get()
}

/// Messenger itself, as a request of the daemon names it.
pub fn own(registered: &Request) -> reference::Dependency {
    reference::Dependency { template: registered.template.clone(), owner: reference::Owner::Template }
}

/// What Messenger asks of the daemon:
///
/// 1. `get` over itself, whose record lists the agents attached to it.
/// 2. `list` over the templates of those agents, which carry their
///    images' digests.
/// 3. `message` over those agents, to notify them of what they have
///    unread.
fn permissions() -> Vec<Grant> {
    vec![
        Grant::Agents(agents::Permission::Over { actions: vec![agents::Over::Message], within: agents::Within::Attached }),
        Grant::DependencyTools(dependency_tools::Permission::Over { actions: vec![dependency_tools::Over::Get], within: dependency_tools::Within::Itself }),
        Grant::AgentsTemplates(agents_templates::Permission::Over { actions: vec![agents_templates::Over::List], within: agents_templates::Within::Attached }),
    ]
}

/// A `400`, with its kind and why.
fn refused(kind: &str, error: &str) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({ "kind": kind, "error": error })))
}

/// `POST /register`: arguments that are not [`Arguments`] are `400`;
/// a registration that does not say the tool is its template's is
/// `400`, since the image's scope is `template`; a second is `409`;
/// otherwise `200` with [`permissions`], and the agents owed a
/// notification are looked for: see [`notify::bootstrap`].
pub async fn register(Shared(state): Shared<Arc<State>>, Json(request): Json<Request>) -> Result<(StatusCode, Json<Response>), (StatusCode, Json<Value>)> {
    serde_json::from_value::<Arguments>(request.arguments.clone()).map_err(|error| refused("arguments", &error.to_string()))?;
    let Which::Owner(key::Owner::Template) = request.which else {
        return Err(refused("owner", "Messenger is its template's, and this registration says otherwise"));
    };
    if REGISTERED.set(request).is_err() {
        return Err((StatusCode::CONFLICT, Json(json!({ "kind": "registered", "error": "Messenger is registered, and it never changes" }))));
    }
    tokio::spawn(notify::bootstrap(state));
    Ok((StatusCode::OK, Json(Response { dependencies: Vec::new(), permissions: permissions() })))
}
