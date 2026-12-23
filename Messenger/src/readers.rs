//! Each user's own connections, as its own role, kept open for its
//! queries.
//!
//! The database is the civilization's, and a connection to it is made through
//! the proxy, the provider and the civilization, each step a round trip that
//! may cross the internet: made for every query, the making is most of
//! the query's time. So each user has a few, made when first needed and
//! kept.
//!
//! The rules:
//!
//! 1. **One pool a user**, of at most [`MOST`] connections as the user's
//!    own role, made only when a query asks for one (lazily), and each
//!    closed after [`IDLE`] unused.
//! 2. **Set once, as it is made**: its `search_path` is the user's
//!    schema, a statement runs at most [`TIMEOUT`], and every transaction
//!    is read-only. A query cannot change them: it runs inside a
//!    `SELECT` (`query::run`).
//! 3. **Whose views are current is remembered** for the container's
//!    life, so a query asks the store only for a user it has not seen.
//! 4. **A user removed is forgotten**: its pool closed, and its views no
//!    longer current, for its role and schema are gone.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use diverge_sdk::container_proxy::inside::{Client, Scope};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};

use crate::failure::Failure;
use crate::views;

/// The most connections a user keeps: rule 1.
const MOST: u32 = 4;

/// How long a connection is kept unused: rule 1.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// The longest a statement runs: rule 2.
pub const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Every user's pool, and whose views are current.
#[derive(Default)]
pub struct Readers {
    pools: Mutex<HashMap<i32, PgPool>>,
    current: Mutex<HashSet<i32>>,
}

impl Readers {
    /// The user's pool: rules 1 and 2.
    pub fn pool(&self, client: &Client, me: i32) -> Result<PgPool, Failure> {
        let mut pools = self.pools.lock().map_err(|_| Failure::Store("the pools are poisoned".to_string()))?;
        if let Some(pool) = pools.get(&me) {
            return Ok(pool.clone());
        }
        let schema = views::name(me);
        let set = format!(
            "SET search_path = {schema}; SET statement_timeout = {}; SET default_transaction_read_only = on;",
            TIMEOUT.as_millis()
        );
        let pool = PgPoolOptions::new()
            .max_connections(MOST)
            .min_connections(0)
            .idle_timeout(IDLE)
            .after_connect(move |connection, _| {
                let set = set.clone();
                Box::pin(async move {
                    sqlx::raw_sql(AssertSqlSafe(set)).execute(connection).await?;
                    Ok(())
                })
            })
            .connect_lazy(&client.postgres_url_as(Scope::Template, &schema))?;
        pools.insert(me, pool.clone());
        Ok(pool)
    }

    /// Whether the user's views are current: rule 3.
    pub fn current(&self, me: i32) -> bool {
        self.current.lock().is_ok_and(|current| current.contains(&me))
    }

    /// The user's views are current from now on: rule 3.
    pub fn made(&self, me: i32) {
        if let Ok(mut current) = self.current.lock() {
            current.insert(me);
        }
    }

    /// Rule 4.
    pub fn forget(&self, me: i32) {
        if let Ok(mut current) = self.current.lock() {
            current.remove(&me);
        }
        let pool = self.pools.lock().ok().and_then(|mut pools| pools.remove(&me));
        if let Some(pool) = pool {
            tokio::spawn(async move { pool.close().await });
        }
    }
}
