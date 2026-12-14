//! What Messenger takes as its arguments: nothing.

use serde::{Deserialize, Serialize};

/// Messenger takes no arguments: `{}`. Any member is refused.
//
// It runs as a lazy tool whose scope is `template`: one container and
// one database, shared by every agent that has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {}
