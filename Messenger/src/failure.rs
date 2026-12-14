//! Why a tool call did not do what it was asked.

use std::fmt;

/// A tool call's failure, said to the calling agent as the tool's
/// error result.
#[derive(Debug)]
pub enum Failure {
    /// Messenger has not been registered yet.
    Unregistered,
    /// The call carried no attested agent.
    Caller(String),
    /// The tool's parameters are not what it takes.
    Parameters(String),
    /// The call asks for something it may not have: the agent should
    /// read why and ask again differently.
    Refused(String),
    /// The caller has Messenger, and yet is not among the agents the
    /// daemon lists as having it: this cannot happen.
    Unlisted,
    /// The daemon could not be reached, or answered with an error.
    Daemon(String),
    /// The database could not be reached, or refused a statement.
    Store(String),
    /// The caller's own SQL failed.
    Query(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Unregistered => f.write_str("Messenger has not been registered yet"),
            Failure::Caller(why) => write!(f, "Messenger serves agents, and could not tell which agent is calling: {why}"),
            Failure::Parameters(why) => write!(f, "the parameters are not what this tool takes: {why}"),
            Failure::Refused(why) => f.write_str(why),
            Failure::Unlisted => f.write_str("you are not among the agents that have Messenger, which cannot happen"),
            Failure::Daemon(why) => write!(f, "the daemon could not be asked: {why}"),
            Failure::Store(why) => write!(f, "Messenger's data could not be read or written: {why}"),
            Failure::Query(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Failure {}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Failure::Store(error.to_string())
    }
}

/// A [`Failure::Refused`], formatted.
macro_rules! refused {
    ($($argument:tt)*) => {
        $crate::failure::Failure::Refused(format!($($argument)*))
    };
}

pub(crate) use refused;
