# `sql_query` without roles

Diverge is removing a compartment's custom roles. A compartment will
be one database with one role, `admin`, its owner, and every
connection to it will be `admin`. Today Messenger gives each user a
role of its own, and that role is what keeps one user's `sql_query`
from another's messages (see [TOOLS.md](TOOLS.md)). This report says
how Messenger will do the same without it.

**This is a design. None of it is built, and it has not been tested.**
[Before it is built](#before-it-is-built) says what must be.

## What does not change

- An agent still sends any single read-only statement, in PostgreSQL's
  syntax, and it still runs in Postgres, on the real data. Nothing is
  copied, and no SQL is parsed.
- It still sees the same four tables, `users`, `groups`,
  `users_groups` and `messages`, holding only what it may see.
  `sql_schema` answers the same.
- Queries of any number of callers still run at the same time.

## The idea

Postgres can hide a table's rows by a rule on the table: **row-level
security**. An owner is normally exempt from its own tables' rules,
but `FORCE ROW LEVEL SECURITY` holds the owner to them too.

The rule has to know who is asking, and a query must not be able to
lie about it. A setting such as `user = 7` is no use: any query can
change a setting. So the setting holds a **secret**. A query can change
it, but cannot guess another user's.

| | Today | Without roles |
|---|---|---|
| Roles | one per user | none but `admin` |
| Views | four per user | four in all |
| Connections for queries | up to 4 per user, each user's own | one pool, shared |
| Who is asking | the connection's role | the secret set for the transaction |
| What hides rows | the role's grants | the rule on each table |

## The secrets

- **Each user has one**, long and random. **Messenger has one too, the
  master secret**, which shows every row, for its own work.
- **They are new each time Messenger starts**, and are kept only in its
  memory. The database holds a hash of each, in a table `secrets`:
  the hash, and the user it stands for, or none for the master.
- **`secrets` has a rule of its own**: a row is visible only to a
  connection that has set the secret it is the hash of.
- On starting, Messenger empties `secrets` and fills it again, so a
  secret of an earlier start is worth nothing.

Two small SQL functions read it: one answers whose secret is set,
`me()`, and one whether it is the master. With no secret set, or a wrong
one, the answer is no one, and every table looks empty.

## The rules on the tables

Every table of the schema `messenger` has a rule, and every rule lets
the master secret see all. Besides that, a user sees:

| Table | Rows |
|---|---|
| `users` | all, as today |
| `groups` | the groups it is a member of |
| `members` | the members of those groups |
| `messages` | its direct conversations, and those groups' messages |
| `reads` | its own |
| `secrets` | its own |
| `notified`, `asked` | none |

The four views stay, to give the tables the names and columns
`schema.sql` states. There is one set of them, which asks `me()` where
each user's now has its id written in.

**Membership needs care.** The rule on `members` has to ask which
groups the caller is in, which is itself a question to `members`, and
Postgres refuses a rule that reads its own table. One way is a second
table of the same pairs, whose rule is only "the rows that are mine",
kept in step by a trigger in the same transaction. The rules of
`groups`, `members` and `messages` then ask that one.

**A table without a rule is open to every agent.** Messenger should
check as it starts that every table in its database has one, forced,
and serve no `sql_query` otherwise.

## One query

1. Take a connection from the shared pool.
2. Begin a **read-only transaction**.
3. Set the caller's secret, the `search_path` and the time limit, **for
   this transaction only**.
4. Run the caller's SQL, as one statement inside a `SELECT`, as now.
5. Roll back, and run `DISCARD ALL`. A connection that could not be
   cleaned is closed, not returned.

The secret lives in the transaction, and a transaction is on one
connection, so queries running at the same time cannot meet. Messenger's
own work uses a separate pool, whose connections hold the master secret.
No connection is ever in both.

A caller should have a limit to how many queries it runs at once (today
it is 4), so that one cannot take the whole pool.

## Why a query cannot get out

| It tries to | What stops it |
|---|---|
| Turn a rule off, or change a table, view or function | that is a write, and the transaction is read-only |
| Make the transaction writable | Postgres refuses once the transaction has run a query, and setting the secret was one |
| End the transaction and begin another | it is a single statement, inside a `SELECT` |
| Read `messenger.messages` directly, not the view | the rule is on the table |
| Set `row_security` to `off` | Postgres then fails the query; it does not show the rows |
| Set another secret | it would have to guess one |
| Find the secrets | it sees only its own row of `secrets`, and a hash is no use |
| Leave something behind for the next query | the rollback and `DISCARD ALL` |

All of this needs `admin` to be neither a superuser nor exempt from
row-level security (`BYPASSRLS`). A compartment's owner is neither.

## What gets weaker

Every connection is now the same role, and Postgres lets a role do two
things to its own connections:

- **Cancel or end them.** An agent's query could stop another's, or
  Messenger's own. No data is shown or half-written. Messenger retries a
  read. It retries a write only where it knows the write was not
  committed, or a message could be sent twice.
- **See the SQL they are running**, in `pg_stat_activity`. Values passed
  as parameters are not shown there. So secrets are always passed as
  parameters, and the caller's SQL should be too, to a function that
  runs it.

One weakness is there today and stays unless it is fixed: a query can
take an advisory lock, and `send_message` uses those to number messages,
so a query could hold up sending until its time limit. Locking a row
instead would fix it, as a read-only transaction can lock no row.

The catalog still shows the names of tables and the text of the views
and rules. None holds a secret or a user's data.

## What changes in the code

| File | Change |
|---|---|
| `src/store.rs` | the secrets, the rules, and the check that every table has one; the pool sets the master secret on each connection |
| `src/views.rs` | one set of views, made with the store; no grants, and no version per user |
| `src/readers.rs` | one shared pool, in place of one per user |
| `src/query.rs` | the transaction above |
| `src/register.rs` | its comment on `role_name`; the registration itself is still used |
| `reports/TOOLS.md` | what the caller is told, and what is true |

A store made by an earlier Messenger keeps its data: the rules are added
to its tables, and each user's old schema, `u<users_id>`, is dropped.
A new user needs a secret as it is added, and a removed one's goes with
it.

## Before it is built

A prototype on a scratch Postgres should show:

1. **Nothing leaks.** Every escape in the table above is tried, and each
   user's results are compared with what the current views give.
2. **Queries at the same time stay apart**: many users, one small pool,
   with queries failing, timing out and being cancelled among them.
3. **It is no slower.** The rules add conditions to every read,
   Messenger's own included. The indexes must still be used on a large
   store.
4. **Removing a user still works**: its rows go by cascade, through the
   rules.

## Not decided yet

- How a query's column names are found when its SQL is passed as a
  parameter. Today the statement is prepared as written, which shows its
  text to the other connections, and is also what makes an error point
  into the caller's own SQL.
- The size of the shared pool, and the limit for each caller.
