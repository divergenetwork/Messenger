//! Whether an account is one of Messenger's users.
//!
//! The rule: **every account is, but one that may do nothing.** An
//! administrator is a user, whatever its authorizer, since every request
//! of its is authorized. Any other account is one unless its authorizer is
//! `"none"`. What an authorizer that is a tool would allow is its own to
//! say, one request at a time, and no list tells it: an account that
//! names one is a user, though it may be refused Messenger's page.

use diverge_sdk::civilization::authorizer::Authorizer;
use diverge_sdk::civilization::endpoints::accounts::list::server::response::Account;

/// Whether the account is one of Messenger's users.
pub fn uses(account: &Account) -> bool {
    account.admin || account.authorizer != Authorizer::NONE
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Whether the account with this authorizer, an administrator or
    /// not, is a user.
    fn user(authorizer: Value, admin: bool) -> bool {
        let account: Account = serde_json::from_value(json!({
            "identity": {"issuer": "https://identity.diverge.network", "subject": "ronald.person"},
            "authorizer": authorizer,
            "connected": false,
            "created": "2026-12-01T00:00:00Z",
            "admin": admin
        }))
        .expect("the account parses");
        uses(&account)
    }

    #[test]
    fn an_account_that_may_do_nothing_is_no_user() {
        assert!(!user(json!("none"), false));
    }

    #[test]
    fn every_other_account_is() {
        assert!(user(json!("admin"), false));
        assert!(user(json!({"template": "aaaa"}), false));
        assert!(user(json!({"template": "aaaa", "agent": {"template": "bbbb", "index": 0}}), false));
    }

    #[test]
    fn an_administrator_is_whatever_its_authorizer() {
        // An administrator the civilization's configuration names starts with `"none"`.
        assert!(user(json!("none"), true));
        assert!(user(json!("admin"), true));
    }
}
