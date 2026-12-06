//! What Messenger takes as its arguments: nothing.

use serde::{Deserialize, Serialize};

/// The arguments a Messenger tool is made with.
///
/// None. `{}` is the one value; any member is refused, so a misspelled
/// setting is never silently ignored.
///
/// # How it runs
///
/// As a dependency tool: a lazy tool whose scope is `template`,
/// declared by every agent that takes part. One container and one
/// database, shared by every agent that declares it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {}
