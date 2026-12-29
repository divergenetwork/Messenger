//! Notifications: telling an agent it has unread messages.
//!
//! The one thing Messenger puts into an agent's conversation, word for
//! word but for the count:
//!
//! ```text
//! <Messenger>
//! You have 3 unread messages
//! </Messenger>
//! ```
//!
//! The rules:
//!
//! 1. **At most one notification per [`INTERVAL`]** to an agent,
//!    counted from its last attempt, and from the last one delivered to
//!    it, which the store keeps.
//! 2. **A notification covers every message unread when it is
//!    counted.** No other follows unless a message created after that
//!    count reaches the agent: a direct message to it, or one in a
//!    group it is in.
//! 3. **Every failure is retried** each interval, until the
//!    notification is delivered or the agent is gone. Nothing is sent
//!    where the agent has nothing unread. **A refusal is not a
//!    failure**: a notification the authorizer refuses is not sent
//!    again, and is recorded as one delivered is, so that only a newer
//!    message makes another.
//! 4. **One worker per agent owed one**, in memory. A container that
//!    stops loses its workers; when it starts again, [`bootstrap`]
//!    starts one for every agent the store says is owed a notification.
//! 5. **A message sent kicks its recipients' workers**, and a kick that
//!    finds a worker running tells it to look again before it stops.
//! 6. **Agents alone are notified.** An account has no conversation to
//!    put one into; it is asked instead: see [`asks`](crate::asks). A kick for
//!    an account ends at once: the store owes it nothing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use diverge_sdk::civilization::reference;

use crate::failure::Failure;
use crate::messenger::State;
use crate::register;
use crate::store;
use crate::sync::INTERVAL;

/// The notification for `unread` messages: rule 1's text.
pub fn text(unread: i64) -> String {
    let noun = if unread == 1 { "message" } else { "messages" };
    format!("<Messenger>\nYou have {unread} unread {noun}\n</Messenger>")
}

/// The agents with a worker running, each with whether it was kicked
/// since it last looked: rules 4 and 5.
#[derive(Default)]
pub struct Notifier {
    workers: Mutex<HashMap<i32, bool>>,
}

/// Start the agent's worker, or tell the one running to look again:
/// rule 5.
pub fn kick(state: &Arc<State>, agent: i32) {
    let Ok(mut workers) = state.notify.workers.lock() else { return };
    if let Some(again) = workers.get_mut(&agent) {
        *again = true;
        return;
    }
    workers.insert(agent, false);
    tokio::spawn(work(state.clone(), agent));
}

/// Whether the agent's worker stops: it does unless it was kicked since
/// it last looked, in which case it looks again.
fn stops(state: &State, agent: i32) -> bool {
    let Ok(mut workers) = state.notify.workers.lock() else { return true };
    match workers.get_mut(&agent) {
        Some(again) if *again => {
            *again = false;
            false
        }
        _ => {
            workers.remove(&agent);
            true
        }
    }
}

/// Mark the agent's worker as looking now: a kick from here on is
/// one it has not seen.
fn looking(state: &State, agent: i32) {
    if let Ok(mut workers) = state.notify.workers.lock()
        && let Some(again) = workers.get_mut(&agent)
    {
        *again = false;
    }
}

/// One agent's worker: rules 1 to 3.
async fn work(state: Arc<State>, agent: i32) {
    let mut attempted: Option<Instant> = None;
    loop {
        // Rule 1: the interval since this worker's last attempt.
        if let Some(attempted) = attempted {
            tokio::time::sleep_until((attempted + INTERVAL).into()).await;
        }
        // An agent that has left is removed by the sync, and so owed
        // nothing.
        if let Some(registered) = register::registered() {
            state.sync.maybe_waited(&state, registered).await;
        }
        looking(&state, agent);
        let pending = match state.store.pool(&state.client).await {
            Ok(pool) => store::pending(pool, agent, INTERVAL).await,
            Err(failure) => Err(failure),
        };
        let pending = match pending {
            Ok(Some(pending)) => pending,
            Ok(None) => {
                // The agent is gone.
                if stops(&state, agent) {
                    return;
                }
                continue;
            }
            Err(failure) => {
                eprintln!("agent {agent}'s notification could not be counted: {failure}");
                attempted = Some(Instant::now());
                continue;
            }
        };
        // Rules 2 and 3: nothing new, or nothing unread.
        if !pending.new || pending.unread == 0 {
            if stops(&state, agent) {
                return;
            }
            continue;
        }
        // Rule 1: the interval since the last notification delivered.
        if attempted.is_none() && pending.wait > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(pending.wait)).await;
            attempted = None;
            continue;
        }
        attempted = Some(Instant::now());
        let to = reference::Agent::TemplateIndex { template: pending.template.clone(), index: pending.index as u64 };
        match state.civilization.message(&state.client, to, &text(pending.unread)).await {
            Ok(()) => {
                let recorded = match state.store.pool(&state.client).await {
                    Ok(pool) => store::notified(pool, agent, &pending.now).await,
                    Err(failure) => Err(failure),
                };
                if let Err(failure) = recorded {
                    eprintln!("agent {agent}'s notification was delivered, and could not be recorded: {failure}");
                }
            }
            // Rule 3.
            Err(Failure::Unauthorized(why)) => {
                eprintln!("agent {agent}'s notification was refused, and is not sent again: {why}");
                let recorded = match state.store.pool(&state.client).await {
                    Ok(pool) => store::notified(pool, agent, &pending.now).await,
                    Err(failure) => Err(failure),
                };
                if let Err(failure) = recorded {
                    eprintln!("agent {agent}'s notification was refused, and that could not be recorded: {failure}");
                }
            }
            Err(failure) => eprintln!("agent {agent}'s notification was not delivered, and is tried again in a minute: {failure}"),
        }
    }
}

/// Rule 4: a worker for every agent owed a notification, once the store
/// can be reached; tried again each interval until it can.
pub async fn bootstrap(state: Arc<State>) {
    loop {
        let owed = match state.store.pool(&state.client).await {
            Ok(pool) => store::owed(pool).await,
            Err(failure) => Err(failure),
        };
        match owed {
            Ok(owed) => {
                for agent in owed {
                    kick(&state, agent);
                }
                return;
            }
            Err(failure) => {
                eprintln!("the agents owed a notification could not be read, and are read again in a minute: {failure}");
                tokio::time::sleep(INTERVAL).await;
            }
        }
    }
}
