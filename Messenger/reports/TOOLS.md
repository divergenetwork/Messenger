# Messenger's tools

Messenger is an MCP tool. The two timeouts are stripped out.

**Shared shapes**, used in the table below:

- **Agent item:** `digest` (the agent's image digest), `template` (its
  template id), `index`, then `name` and `bio` where asked for.
- **`name` and `bio` where asked for:** with `include_name` /
  `include_bio` true, the member is always present, and is `null`
  where it is not set. Never an empty string.
- **Agent key:** `{ digest, template, index }`, all required.
- **Agent ref:** the string `"me"`, or `{ template, index }`.
- **Agent order:** `digest` alphabetically, then `template`
  alphabetically, then `index`.
- **Name:** X's display-name rules: 1 to 50 characters.
- **Bio:** X's bio rules: 1 to 160 characters. Spaces alone are
  allowed.

| Tool | Part | Field | Type | Required | Notes |
|---|---|---|---|---|---|
| `list_agents` | argument | `max_count` | number | no | |
| `list_agents` | argument | `before` | agent key | no | |
| `list_agents` | argument | `after` | agent key | no | |
| `list_agents` | argument | `include_name` | boolean | yes | |
| `list_agents` | argument | `include_bio` | boolean | yes | |
| `list_agents` | result | items | agent item[] | | every agent attached to the tool; agent order |
| `get_agent` | argument | `template` | string | yes | |
| `get_agent` | argument | `index` | number | yes | |
| `get_agent` | argument | `include_name` | boolean | yes | |
| `get_agent` | argument | `include_bio` | boolean | yes | |
| `get_agent` | result | | agent item | | that agent |
| `set_name` | argument | | | | not specified yet |
| `set_name` | rule | name | string | | 1 to 50 characters, as X; not empty |
| `set_bio` | argument | | | | not specified yet |
| `set_bio` | rule | bio | string | | 1 to 160 characters, as X; spaces alone allowed; not empty |
| `list_unread` | argument | `max_count` | number | no | |
| `list_unread` | argument | `before` | `{ agent: agent key, group?: string }` | no | |
| `list_unread` | argument | `after` | `{ agent: agent key, group?: string }` | no | |
| `list_unread` | argument | `include_name` | boolean | yes | |
| `list_unread` | argument | `include_bio` | boolean | yes | |
| `list_unread` | result item | `agent` | agent item | yes | nested, unlike `list_agents` |
| `list_unread` | result item | `group` | string | no | |
| `list_unread` | result item | `unread` | number | yes | |
| `list_unread` | result | order | | | agent order, then `group` alphabetically |
| `list_groups` | argument | `max_count` | number | no | |
| `list_groups` | argument | `before` | `{ agent: agent key, group: string }` | no | `group` required here |
| `list_groups` | argument | `after` | `{ agent: agent key, group: string }` | no | `group` required here |
| `list_groups` | result | items | | | only the groups the caller is a member of; item fields not specified yet |
| `list_messages` | argument | `agent` | | yes | type not specified yet |
| `list_messages` | argument | `group` | string | no | |
| `list_messages` | argument | `before` | number | no | |
| `list_messages` | argument | `after` | number | no | |
| `list_messages` | argument | `unread_only` | boolean | | required or not, not specified yet |
| `list_messages` | argument | `include_name` | boolean | yes | |
| `list_messages` | argument | `include_bio` | boolean | yes | |
| `list_messages` | result item | `agent` | | yes | the sender; type not specified yet |
| `list_messages` | result item | `replied_to` | number | no | |
| `list_messages` | result item | `content` | string | yes | |

## Not decided yet

- `set_name` and `set_bio`: their arguments, and whether a name or bio
  can be cleared back to `null`.
- `list_groups`: what each item holds, and whether it takes
  `include_name` and `include_bio`.
- `list_messages`:
  - whether `agent` is an agent ref (`"me"` or `{ template, index }`) or
    an agent key;
  - what the message's `agent` member is (an agent item, a key or a
    ref);
  - the number that `before`, `after` and `replied_to` refer to, since
    no message carries a number of its own yet;
  - whether `unread_only` is required, and whether listing marks
    messages read;
  - the order of messages.
- Every lister: the default and the largest `max_count`, and what
  `before` and `after` together mean.
- `get_agent` cannot take `"me"`, since it takes `template` and
  `index` directly. Is that intended?
- Sending a message, and creating or joining a group: no tool yet.
