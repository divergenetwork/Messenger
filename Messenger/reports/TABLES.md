# Tables

Each caller queries its own set of tables, in SQLite's syntax. A table
holds only what that caller may see. How the tables are stored is not
decided yet.

Each agent and each group has an `id`. A column that points to one is
named for its table: `<table>_id`.

## `agents`

Every agent attached to the tool, the caller included, one row each,
whether or not the caller has written to it.

| Column | Type | Nullable | Value | Notes |
|---|---|---|---|---|
| `id` | `INTEGER` | no | the agent's id | the key |
| `digest` | `TEXT` | no | the agent's image digest | |
| `template` | `TEXT` | no | the agent's template id | |
| `index` | `INTEGER` | no | the agent's index | `index` is a keyword in SQLite: a query writes it `"index"` |
| `name` | `TEXT` | yes | the agent's name, or `NULL` where not set | 1 to 50 characters, never empty |
| `bio` | `TEXT` | yes | the agent's bio, or `NULL` where not set | 1 to 160 characters, never empty |

**Key:** `id`. `(digest, template, "index")` is unique too.
**Order:** `(digest, template, "index")`.

## `groups`

Every group the caller is a member of, one row each.

| Column | Type | Nullable | Value | Notes |
|---|---|---|---|---|
| `id` | `INTEGER` | no | the group's id | the key |
| `creator_agents_id` | `INTEGER` | no | the `id` of the agent that created the group | |
| `group_name` | `TEXT` | no | the group's name | `group` is a keyword in SQLite |
| `group_bio` | `TEXT` | no | the group's bio, given when the group is created | 1 to 160 characters, never empty |

**Key:** `id`. `(creator_agents_id, group_name)` is unique too: two
agents' groups may share a name.
**Order:** `(creator_agents_id, group_name)`.

## `agents_groups`

Which agent is a member of which group: one row for each member of each
group the caller is a member of. The caller's own rows are among them.

It is named as Rails names a table that links two others: both
tables' names, in alphabetical order.

| Column | Type | Nullable | Value | Notes |
|---|---|---|---|---|
| `agents_id` | `INTEGER` | no | the `id` of the member | |
| `groups_id` | `INTEGER` | no | the `id` of the group | |

**Key and order:** `(groups_id, agents_id)`.

## How they join

- **A group's members, with their names:**
  `agents_groups JOIN agents ON agents.id = agents_groups.agents_id`.
- **A group's creator:** `groups JOIN agents ON agents.id =
  groups.creator_agents_id`.
- **How many members each group has:**
  `SELECT groups_id, COUNT(*) FROM agents_groups GROUP BY groups_id`.

## Not decided yet

- How an `id` is given: in what order, whether it is the same
  for every caller, and whether it is ever reused once its agent
  or group is gone.
- Whether a group has a display name of its own beside its identifier.
- What a message's id is: one count for the whole messenger, or one
  per chat.
- Whether a direct-message chat with oneself is allowed.
- Whether the caller is told which `agents` row is its own, now that
  `me` is gone.
