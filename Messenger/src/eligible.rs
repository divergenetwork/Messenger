//! Whether an account's grants make it one of Messenger's users.
//!
//! The rules:
//!
//! 1. **A grant over tools that reaches Messenger** with `frontend` or
//!    `api` among its actions makes the account a user: what the civilization
//!    asks of an account that opens Messenger's page or calls its API.
//!    `connect` does not: a connect is always for an agent the account
//!    holds, which is a user of its own while Messenger is attached to
//!    it, and makes its account none.
//! 2. **It reaches Messenger** by `within: "any"`, or by a filter
//!    Messenger's own record passes, as the civilization tests it: [`test`]
//!    is `diverge-civilization/src/judge/filter/tools.rs`'s, but for rule 3.
//! 3. **`in_use` is ignored.** It says whether Messenger runs, and
//!    Messenger stopping when idle never changes who its users are.
//! 4. **An administrator** holds every grant, so is a user: the sync
//!    reads that from the accounts list, not from here.

use diverge_sdk::civilization::endpoints::tools::list::client::request::Filter;
use diverge_sdk::civilization::endpoints::tools::list::server::response::Listed;
use diverge_sdk::civilization::grant::tools::{Over, Permission};
use diverge_sdk::civilization::grant::{Grant, Within};
use diverge_sdk::civilization::{key, reference};
use diverge_sdk::shared::permission::tools::Owner;

/// The actions any one of which makes a user: rule 1.
const ACTIONS: [Over; 2] = [Over::Frontend, Over::Api];

/// Whether any of the grants makes its holder a user of Messenger, whose
/// own record is `messenger`: rules 1 and 2.
pub fn reaches(grants: &[Grant], messenger: &Listed) -> bool {
    grants.iter().any(|grant| match grant {
        Grant::Tools(Permission::Over { actions, within }) => {
            actions.iter().any(|action| ACTIONS.contains(action))
                && match within {
                    Within::Any => true,
                    Within::Only(filter) => test(filter, messenger),
                }
        }
        _ => false,
    })
}

/// Whether Messenger's record passes `filter`: the civilization's test, but
/// for `in_use` (rule 3).
fn test(filter: &Filter, tool: &Listed) -> bool {
    let tags = &tool.tags;
    (filter.tools.is_empty() || filter.tools.iter().any(|key| key.template == tool.id && owned(&tool.owner, &key.owner)))
        && (filter.ids.is_empty() || filter.ids.contains(&tool.id))
        && (filter.owners.is_empty() || filter.owners.iter().any(|wanted| owned_by(&tool.owner, wanted)))
        && (filter.creators.is_empty() || filter.creators.contains(&tool.creator))
        && (filter.modes.is_empty() || tool.mode.is_some_and(|mode| filter.modes.contains(&mode)))
        && (filter.scopes.is_empty() || tool.scope.is_some_and(|scope| filter.scopes.contains(&scope)))
        && filter.declared.is_none_or(|wanted| tool.agents.iter().any(|attached| attached.declared.is_some()) == wanted)
        && filter.listed.is_none_or(|wanted| tool.agents.iter().any(|attached| attached.listed) == wanted)
        && filter.agents.iter().all(|wanted| tool.agents.iter().any(|attached| attached.agent.name.as_ref() == Some(wanted)))
        && filter.all_tags.iter().all(|tag| tags.contains(tag))
        && (filter.any_tags.is_empty() || filter.any_tags.iter().any(|tag| tags.contains(tag)))
        && filter.created_from.is_none_or(|from| tool.created >= from)
        && filter.created_to.is_none_or(|to| tool.created <= to)
}

/// Whether the owner is the one the reference names: an agent by its
/// name or by its template and index, nobody, or another civilization.
fn owned_by(owner: &key::Owner, reference: &reference::Owner) -> bool {
    match (owner, reference) {
        (key::Owner::Agent(agent), reference::Owner::Agent(reference::Agent::Name { name })) => agent.name.as_ref() == Some(name),
        (key::Owner::Agent(agent), reference::Owner::Agent(reference::Agent::TemplateIndex { template, index })) => &agent.template == template && agent.index == *index,
        (key::Owner::Template, reference::Owner::Template) => true,
        (key::Owner::Civilization(place), reference::Owner::Civilization(wanted)) => place == wanted,
        _ => false,
    }
}

/// Whether the owner is the one a filter's tool key names: an agent by
/// its template and index, or nobody.
fn owned(owner: &key::Owner, wanted: &Owner) -> bool {
    match (owner, wanted) {
        (key::Owner::Agent(agent), Owner::Agent(key)) => agent.template == key.template && agent.index == key.index,
        (key::Owner::Template, Owner::Template) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const MESSENGER: &str = "aaaa";
    const OTHER: &str = "bbbb";

    /// Messenger's record, as `tools get` answers it.
    fn messenger() -> Listed {
        serde_json::from_value(json!({
            "id": MESSENGER,
            "owner": "template",
            "mode": "lazy",
            "scope": "template",
            "created": "2026-12-01T00:00:00Z",
            "creator": {"type": "client", "identity": {"issuer": "https://identity.diverge.network", "subject": "ronald.admin"}},
            "tags": ["chat", "team"],
            "agents": [
                {"agent": {"template": "t1", "index": 0, "name": "alice"}, "declared": "2026-12-01T00:00:00Z", "listed": false},
                {"agent": {"template": "t1", "index": 1}, "listed": true}
            ],
            "active": false,
            "deployed": true
        }))
        .expect("the record parses")
    }

    /// Whether one grant, as the civilization's role holds it, makes a user.
    fn user(grant: Value) -> bool {
        let grant: Grant = serde_json::from_value(grant).expect("the grant parses");
        reaches(&[grant], &messenger())
    }

    /// Whether a `frontend` grant within the filter makes a user.
    fn within(filter: Value) -> bool {
        user(json!({"tools": {"actions": ["frontend"], "within": filter}}))
    }

    #[test]
    fn either_action_within_any() {
        assert!(user(json!({"tools": {"actions": ["frontend"], "within": "any"}})));
        assert!(user(json!({"tools": {"actions": ["get", "api"], "within": "any"}})));
    }

    #[test]
    fn no_other_action() {
        assert!(!user(json!({"tools": {"actions": ["get", "list", "logs", "exec"], "within": "any"}})));
        // A connect is for an agent the account holds, never for the account.
        assert!(!user(json!({"tools": {"actions": ["connect"], "within": "any"}})));
    }

    #[test]
    fn no_tagging_grant_and_no_other_kind() {
        assert!(!user(json!({"tools": {"actions": ["tag"], "within": "any", "tags": "any"}})));
        assert!(!user(json!({"agents": {"actions": ["message"], "within": "any"}})));
        assert!(!reaches(&[], &messenger()));
    }

    #[test]
    fn ids() {
        assert!(within(json!({"ids": [MESSENGER]})));
        assert!(within(json!({"ids": [OTHER, MESSENGER]})));
        assert!(!within(json!({"ids": [OTHER]})));
    }

    #[test]
    fn tools_keys() {
        assert!(within(json!({"tools": [{"template": MESSENGER, "owner": "template"}]})));
        assert!(!within(json!({"tools": [{"template": OTHER, "owner": "template"}]})));
        assert!(!within(json!({"tools": [{"template": MESSENGER, "owner": {"agent": {"template": "t1", "index": 0}}}]})));
    }

    #[test]
    fn owners() {
        assert!(within(json!({"owners": ["template"]})));
        assert!(!within(json!({"owners": [{"agent": {"name": "alice"}}]})));
    }

    #[test]
    fn tags() {
        assert!(within(json!({"all_tags": ["chat", "team"]})));
        assert!(!within(json!({"all_tags": ["chat", "secret"]})));
        assert!(within(json!({"any_tags": ["secret", "team"]})));
        assert!(!within(json!({"any_tags": ["secret"]})));
    }

    #[test]
    fn agents_by_name() {
        assert!(within(json!({"agents": ["alice"]})));
        assert!(!within(json!({"agents": ["alice", "bob"]})));
    }

    #[test]
    fn declared_and_listed() {
        assert!(within(json!({"declared": true})));
        assert!(!within(json!({"declared": false})));
        assert!(within(json!({"listed": true})));
        assert!(!within(json!({"listed": false})));
    }

    #[test]
    fn creators() {
        assert!(within(json!({"creators": [{"type": "client", "identity": {"issuer": "https://identity.diverge.network", "subject": "ronald.admin"}}]})));
        assert!(!within(json!({"creators": [{"type": "client", "identity": {"issuer": "https://identity.diverge.network", "subject": "ronald.other"}}]})));
    }

    #[test]
    fn modes_and_scopes() {
        assert!(within(json!({"modes": ["lazy"]})));
        assert!(!within(json!({"modes": ["eager"]})));
        assert!(within(json!({"scopes": ["template"]})));
        assert!(!within(json!({"scopes": ["instance"]})));
    }

    #[test]
    fn created() {
        assert!(within(json!({"created_from": "2026-11-01T00:00:00Z", "created_to": "2026-12-01T00:00:00Z"})));
        assert!(!within(json!({"created_from": "2026-12-02T00:00:00Z"})));
        assert!(!within(json!({"created_to": "2026-11-30T00:00:00Z"})));
    }

    #[test]
    fn in_use_is_ignored() {
        assert!(within(json!({"in_use": true})));
        assert!(within(json!({"in_use": false})));
    }

    #[test]
    fn every_member_of_a_filter_must_pass() {
        assert!(within(json!({"ids": [MESSENGER], "any_tags": ["chat"]})));
        assert!(!within(json!({"ids": [MESSENGER], "any_tags": ["secret"]})));
    }

    #[test]
    fn one_grant_of_several_is_enough() {
        let grants: Vec<Grant> = serde_json::from_value(json!([
            {"tools": {"actions": ["frontend"], "within": {"ids": [OTHER]}}},
            {"tools": {"actions": ["api"], "within": {"ids": [MESSENGER]}}}
        ]))
        .expect("the grants parse");
        assert!(reaches(&grants, &messenger()));
    }
}
