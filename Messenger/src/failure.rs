//! Why a tool call did not do what it was asked.

use std::fmt;

use crate::caller::Who;

/// A tool call's failure, said to the caller as the tool's error
/// result.
#[derive(Debug)]
pub enum Failure {
    /// Messenger has not been registered yet.
    Unregistered,
    /// The call carried no attested agent or account.
    Caller(String),
    /// The tool's parameters are not what it takes.
    Parameters(String),
    /// The call asks for something it may not have: the caller should
    /// read why and ask again differently.
    Refused(String),
    /// The caller reached Messenger, and yet is not among its users,
    /// even after a sync.
    Unlisted(Box<Who>),
    /// The civilization could not be reached, or answered with an error.
    Civilization(String),
    /// The database could not be reached, or refused a statement.
    Store(String),
    /// The caller's own SQL failed.
    Query(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Unregistered => f.write_str("Messenger has not been registered yet"),
            Failure::Caller(why) => write!(f, "Messenger serves agents and accounts, and could not tell which is calling: {why}"),
            Failure::Parameters(why) => write!(f, "the parameters are not what this tool takes: {why}"),
            Failure::Refused(why) => f.write_str(why),
            Failure::Unlisted(who) if matches!(**who, Who::Agent(_)) => f.write_str("you are not among the agents that have Messenger, which cannot happen"),
            Failure::Unlisted(who) if matches!(**who, Who::AccountAgent(_)) => write!(f, "{who} is not among Messenger's users: an account's agent is one while Messenger is attached to it, within seconds of being attached"),
            Failure::Unlisted(who) => write!(
                f,
                "{who} is not among Messenger's users. An account is one when a role it holds grants `frontend` or `api` over Messenger, or when it is an administrator; one just given access is a user within seconds"
            ),
            Failure::Civilization(why) => write!(f, "the civilization could not be asked: {why}"),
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
