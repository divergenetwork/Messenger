//! Mentions: `<@users_id>` in a message names one user, and
//! `<@everyone>` everyone in its conversation.
//!
//! The rules:
//!
//! 1. **A mention is exactly `<@` and a `users_id` or `everyone`, and
//!    `>`.** Anything else is text: `@everyone` and `@name` mention no
//!    one.
//! 2. **A mention is read from the message as it is kept**; nothing is
//!    kept of it beside the message's own content.
//! 3. **Shown to a person, a mention is `@` and the name**:
//!    [`shown`].

/// What a message mentions: the users, by id, each once, in the
/// order first written; and whether it mentions everyone. Rule 1.
pub fn of(content: &str) -> (Vec<i32>, bool) {
    let (mut users, mut everyone) = (Vec::new(), false);
    for mention in parts(content).into_iter().filter_map(|part| match part {
        Part::Mention(mention) => Some(mention),
        Part::Text(_) => None,
    }) {
        match mention {
            Mention::Everyone => everyone = true,
            Mention::User(user) if !users.contains(&user) => users.push(user),
            Mention::User(_) => {}
        }
    }
    (users, everyone)
}

/// The message as a person reads it: each mention `@` and the name
/// `name` gives the user. Rule 3.
pub fn shown(content: &str, name: impl Fn(i32) -> String) -> String {
    parts(content)
        .into_iter()
        .map(|part| match part {
            Part::Text(text) => text.to_string(),
            Part::Mention(Mention::Everyone) => "@everyone".to_string(),
            Part::Mention(Mention::User(user)) => format!("@{}", name(user)),
        })
        .collect()
}

/// One mention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mention {
    User(i32),
    Everyone,
}

/// A message, cut into its text and its mentions.
#[derive(Debug, PartialEq, Eq)]
enum Part<'a> {
    Text(&'a str),
    Mention(Mention),
}

/// Rule 1.
fn parts(content: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let (mut rest, mut text) = (content, 0);
    while let Some(at) = rest[text..].find("<@").map(|at| at + text) {
        let after = &rest[at + 2..];
        let mention = after.find('>').and_then(|end| match &after[..end] {
            "everyone" => Some((Mention::Everyone, end)),
            id if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) => id.parse().ok().map(|id| (Mention::User(id), end)),
            _ => None,
        });
        match mention {
            Some((mention, end)) => {
                if at > 0 {
                    parts.push(Part::Text(&rest[..at]));
                }
                parts.push(Part::Mention(mention));
                rest = &after[end + 1..];
                text = 0;
            }
            None => text = at + 2,
        }
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_form_mentions() {
        assert_eq!(of("hi <@3> and <@12>, <@3> again, <@everyone>"), (vec![3, 12], true));
        assert_eq!(of("@everyone @ana <@> <@x> <@-1> <@ 3> <@3"), (Vec::new(), false));
        assert_eq!(of("<@<@7>>"), (vec![7], false));
    }

    #[test]
    fn a_person_reads_names() {
        let name = |user: i32| if user == 3 { "Ana".to_string() } else { format!("user {user}") };
        assert_eq!(shown("hi <@3>, <@everyone>: see <@9>. <@x>", name), "hi @Ana, @everyone: see @user 9. <@x>");
        assert_eq!(shown("", name), "");
    }
}
