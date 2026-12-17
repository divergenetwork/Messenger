//! What changed, told to every page that is open, so that it shows what
//! is new as it happens.
//!
//! The rules:
//!
//! 1. **Every write tells what it changed**, once it is committed:
//!    a [`Change`] on [`Live`]. Nothing is told of a write that failed.
//! 2. **A change names who it concerns**, and a page hears only the
//!    changes that concern its own user: [`for_me`]. A direct message
//!    concerns its two users, a group's message and a change to a
//!    group its members (those it had before and those it has after),
//!    a read its reader. A change to `users` concerns everyone, since
//!    everyone sees `users`.
//! 3. **What a page hears is what changed, never what it now holds.**
//!    The page reads that again with `sql_query`, as its own user, so
//!    nothing reaches anyone here that their tables would not show.
//! 4. **A page that falls behind is told to read everything again**,
//!    rather than what it missed: [`Event::Resync`].

use serde_json::{Value, json};
use tokio::sync::broadcast;

/// How many changes are kept for a page slow to take them: rule 4.
const KEPT: usize = 256;

/// A conversation, as one of its users sees it: the other user of a
/// direct conversation, or the group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// A direct conversation, with this user.
    User(i32),
    /// A group's conversation.
    Group(i32),
}

/// What changed, and who it concerns: rule 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A message in the direct conversation of the two users.
    Direct([i32; 2]),
    /// A message in the group, which has these members.
    Group { group: i32, members: Vec<i32> },
    /// The reader marked the conversation read.
    Read { reader: i32, seen: Seen },
    /// A group, or who is in it, changed, for these users.
    Groups(Vec<i32>),
    /// A user came, went, or changed their name or bio.
    Users,
}

/// What a page hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A conversation has a new message, or was marked read.
    Conversation(Seen),
    /// The page's groups, or who is in them, changed.
    Groups,
    /// `users` changed.
    Users,
    /// The page fell behind: read everything again.
    Resync,
}

impl Event {
    /// The event's name on the stream.
    pub fn name(&self) -> &'static str {
        match self {
            Event::Conversation(_) => "conversation",
            Event::Groups => "groups",
            Event::Users => "users",
            Event::Resync => "resync",
        }
    }

    /// The event's data on the stream.
    pub fn data(&self) -> Value {
        match self {
            Event::Conversation(Seen::User(user)) => json!({ "users_id": user }),
            Event::Conversation(Seen::Group(group)) => json!({ "groups_id": group }),
            Event::Groups | Event::Users | Event::Resync => json!({}),
        }
    }
}

/// What the page of the user `me` hears of a change, if anything: rule 2.
pub fn for_me(change: &Change, me: i32) -> Option<Event> {
    match change {
        Change::Direct([a, b]) if *a == me => Some(Event::Conversation(Seen::User(*b))),
        Change::Direct([a, b]) if *b == me => Some(Event::Conversation(Seen::User(*a))),
        Change::Direct(_) => None,
        Change::Group { group, members } => members.contains(&me).then_some(Event::Conversation(Seen::Group(*group))),
        Change::Read { reader, seen } => (*reader == me).then_some(Event::Conversation(*seen)),
        Change::Groups(users) => users.contains(&me).then_some(Event::Groups),
        Change::Users => Some(Event::Users),
    }
}

/// Where changes are told, and heard.
pub struct Live {
    sender: broadcast::Sender<Change>,
}

impl Default for Live {
    fn default() -> Live {
        Live { sender: broadcast::channel(KEPT).0 }
    }
}

impl Live {
    /// Tell a change: rule 1. Told to no page, it is gone.
    pub fn tell(&self, change: Change) {
        let _ = self.sender.send(change);
    }

    /// Hear every change told from now on.
    pub fn hear(&self) -> broadcast::Receiver<Change> {
        self.sender.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_message_reaches_its_two_users_each_as_the_other() {
        let change = Change::Direct([3, 7]);
        assert_eq!(for_me(&change, 3), Some(Event::Conversation(Seen::User(7))));
        assert_eq!(for_me(&change, 7), Some(Event::Conversation(Seen::User(3))));
        assert_eq!(for_me(&change, 5), None);
    }

    #[test]
    fn a_group_message_reaches_its_members_only() {
        let change = Change::Group { group: 2, members: vec![1, 4] };
        assert_eq!(for_me(&change, 4), Some(Event::Conversation(Seen::Group(2))));
        assert_eq!(for_me(&change, 9), None);
    }

    #[test]
    fn a_read_reaches_its_reader_only() {
        let change = Change::Read { reader: 1, seen: Seen::Group(2) };
        assert_eq!(for_me(&change, 1), Some(Event::Conversation(Seen::Group(2))));
        assert_eq!(for_me(&change, 4), None);
    }

    #[test]
    fn a_removed_member_hears_of_the_group_and_others_do_not() {
        let change = Change::Groups(vec![1, 6]);
        assert_eq!(for_me(&change, 6), Some(Event::Groups));
        assert_eq!(for_me(&change, 2), None);
    }

    #[test]
    fn users_reach_everyone() {
        assert_eq!(for_me(&Change::Users, 42), Some(Event::Users));
    }

    #[test]
    fn events_are_named_and_carry_the_conversation() {
        assert_eq!(Event::Conversation(Seen::User(7)).data(), json!({ "users_id": 7 }));
        assert_eq!(Event::Conversation(Seen::Group(2)).name(), "conversation");
        assert_eq!(Event::Resync.data(), json!({}));
    }
}
