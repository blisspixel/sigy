//! Scoped cooperative SQLite work bounds. No bound forces blocked external I/O to return.
//!
//! One connection owns its progress dispatcher. At most one scope may be active.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rusqlite::Connection;

use crate::{Error, Result};

const CHECKPOINT_OPS: i32 = 1_000;

/// Owns one permanent progress dispatcher. Scopes change its bounded state,
/// without replacing a connection hook through a shared reference.
#[derive(Debug)]
pub(crate) struct QueryConnection {
    inner: Connection,
    active: Arc<Mutex<Option<Active>>>,
}

#[derive(Debug)]
struct Active {
    deadline: Instant,
    ops: Arc<AtomicU64>,
    maximum_ops: u64,
}

impl QueryConnection {
    pub(super) fn new(inner: Connection) -> Result<Self> {
        let mut connection = Self {
            inner,
            active: Arc::new(Mutex::new(None)),
        };
        connection.install(CHECKPOINT_OPS)?;
        Ok(connection)
    }

    fn install(&mut self, checkpoint: i32) -> Result<()> {
        let checkpoint =
            u64::try_from(checkpoint).map_err(|_| Error::InvalidInput("query work checkpoint"))?;
        if checkpoint == 0 {
            return Err(Error::InvalidInput("query work checkpoint"));
        }
        let active = Arc::clone(&self.active);
        self.inner.progress_handler(
            i32::try_from(checkpoint).map_err(|_| Error::InvalidInput("query work checkpoint"))?,
            Some(move || {
                let Ok(active) = active.lock() else {
                    return true;
                };
                active.as_ref().is_some_and(|scope| {
                    let previous = scope.ops.fetch_add(checkpoint, Ordering::Relaxed);
                    previous >= scope.maximum_ops.saturating_sub(checkpoint)
                        || Instant::now() >= scope.deadline
                })
            }),
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn checkpoint_for_test(&mut self, checkpoint: i32) -> Result<()> {
        self.install(checkpoint)
    }
}

impl std::ops::Deref for QueryConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.inner
    }
}

impl std::ops::DerefMut for QueryConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.inner
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub wall: Duration,
    pub vm_ops: u64,
    pub lock_wait: Duration,
}

impl Limits {
    /// Whole retained-reader history integrity, not an interactive projection.
    pub(crate) const RETAINED_HISTORY: Self = Self {
        wall: Duration::from_millis(1_000),
        vm_ops: 4_000_000,
        lock_wait: Duration::from_millis(10),
    };

    pub(crate) const TASK_EVIDENCE: Self = Self {
        wall: Duration::from_millis(100),
        vm_ops: 4_000_000,
        lock_wait: Duration::from_millis(10),
    };

    pub(crate) const ARCHIVE_SEARCH: Self = Self {
        wall: Duration::from_millis(1_000),
        vm_ops: 4_000_000,
        lock_wait: Duration::from_millis(10),
    };

    #[must_use]
    pub(crate) const fn with_wall(mut self, wall: Duration) -> Self {
        self.wall = wall;
        self
    }
}

pub(crate) struct QueryWork<'a> {
    connection: &'a QueryConnection,
    previous_wait: Duration,
    deadline: Instant,
    ops: Arc<AtomicU64>,
    maximum_ops: u64,
    cleared: bool,
}

impl<'a> QueryWork<'a> {
    /// Arms one connection-local scope and short lock wait, also inside transactions.
    pub(crate) fn start(connection: &'a QueryConnection, limits: Limits) -> Result<Self> {
        if limits.wall.is_zero() || limits.vm_ops == 0 {
            return Err(Error::InvalidInput("query work bounds"));
        }
        {
            let active = connection
                .active
                .lock()
                .map_err(|_| Error::Analysis("query-work-state-unavailable"))?;
            if active.is_some() {
                return Err(Error::InvalidInput("nested query work guard"));
            }
        }
        let deadline = Instant::now()
            .checked_add(limits.wall)
            .ok_or(Error::InvalidInput("query work deadline"))?;
        let previous_ms: u32 =
            connection.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        connection.busy_timeout(limits.lock_wait.min(limits.wall))?;
        let guard = Self {
            connection,
            previous_wait: Duration::from_millis(u64::from(previous_ms)),
            deadline,
            ops: Arc::new(AtomicU64::new(0)),
            maximum_ops: limits.vm_ops,
            cleared: false,
        };
        let mut active = connection
            .active
            .lock()
            .map_err(|_| Error::Analysis("query-work-state-unavailable"))?;
        *active = Some(Active {
            deadline,
            ops: Arc::clone(&guard.ops),
            maximum_ops: limits.vm_ops,
        });
        Ok(guard)
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.ops.load(Ordering::Relaxed) >= self.maximum_ops || Instant::now() >= self.deadline
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.exhausted() {
            Err(Error::Analysis("query-work-exhausted"))
        } else {
            Ok(())
        }
    }

    pub(crate) fn check_connection(&self, connection: &Connection) -> Result<()> {
        if !std::ptr::eq(
            std::ptr::from_ref(&self.connection.inner),
            std::ptr::from_ref(connection),
        ) {
            return Err(Error::InvalidInput("query work connection"));
        }
        self.check()
    }

    /// Disarms the scope and restores lock policy; callers surface cleanup errors.
    pub(crate) fn finish(mut self) -> Result<()> {
        let hook = self.clear();
        let wait = self.connection.busy_timeout(self.previous_wait);
        self.cleared = hook.is_ok() && wait.is_ok();
        hook?;
        wait?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let mut active = self
            .connection
            .active
            .lock()
            .map_err(|_| Error::Analysis("query-work-state-unavailable"))?;
        *active = None;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn checkpoint_ops(&self) -> u64 {
        self.ops.load(Ordering::Relaxed)
    }
}

impl Drop for QueryWork<'_> {
    fn drop(&mut self) {
        if !self.cleared {
            let _ = self.clear();
            let _ = self.connection.busy_timeout(self.previous_wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPENSIVE: &str = "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<10000) SELECT sum(x) FROM n";

    #[test]
    fn nested_scope_refusal_preserves_the_outer_budget_and_later_queries() -> Result<()> {
        let mut connection = QueryConnection::new(Connection::open_in_memory()?)?;
        connection.checkpoint_for_test(1)?;
        connection.busy_timeout(Duration::from_millis(37))?;
        let limits = Limits {
            wall: Duration::from_secs(10),
            vm_ops: 2_000,
            lock_wait: Duration::from_millis(1),
        };
        let work = QueryWork::start(&connection, limits)?;
        assert!(matches!(
            QueryWork::start(&connection, limits),
            Err(Error::InvalidInput("nested query work guard"))
        ));
        let result = connection.query_row(EXPENSIVE, [], |row| row.get::<_, i64>(0));
        assert!(
            matches!(result, Err(rusqlite::Error::SqliteFailure(ref error, _)) if error.code == rusqlite::ErrorCode::OperationInterrupted)
        );
        assert!(work.exhausted());
        work.finish()?;
        assert_eq!(
            connection.query_row(EXPENSIVE, [], |row| row.get::<_, i64>(0))?,
            50_005_000
        );
        assert_eq!(
            connection.pragma_query_value(None, "busy_timeout", |row| row.get::<_, u32>(0))?,
            37
        );
        let work = QueryWork::start(&connection, limits)?;
        assert_eq!(work.checkpoint_ops(), 0);
        work.finish()?;
        Ok(())
    }

    #[test]
    fn poisoned_dispatcher_refuses_scopes_and_interrupts_sql() -> Result<()> {
        let mut connection = QueryConnection::new(Connection::open_in_memory()?)?;
        assert!(connection.checkpoint_for_test(0).is_err());
        assert!(connection.checkpoint_for_test(-1).is_err());
        let work = QueryWork::start(&connection, Limits::TASK_EVIDENCE)?;
        let state = Arc::clone(&connection.active);
        let poison = std::thread::spawn(move || {
            if let Ok(_locked) = state.lock() {
                panic!("test-controlled dispatcher fault");
            }
        })
        .join();
        assert!(poison.is_err());
        assert!(work.finish().is_err());
        assert!(matches!(
            QueryWork::start(&connection, Limits::TASK_EVIDENCE),
            Err(Error::Analysis("query-work-state-unavailable"))
        ));
        let result = connection.query_row(EXPENSIVE, [], |row| row.get::<_, i64>(0));
        assert!(
            matches!(result, Err(rusqlite::Error::SqliteFailure(ref error, _)) if error.code == rusqlite::ErrorCode::OperationInterrupted)
        );
        Ok(())
    }

    #[test]
    fn connection_dispatchers_are_independent_and_unwind_disarms_the_scope() -> Result<()> {
        let first = QueryConnection::new(Connection::open_in_memory()?)?;
        let second = QueryConnection::new(Connection::open_in_memory()?)?;
        let limits = Limits {
            wall: Duration::from_secs(10),
            vm_ops: 2_000,
            lock_wait: Duration::ZERO,
        };
        let work = QueryWork::start(&first, limits)?;
        assert!(work.check_connection(&second).is_err());
        assert_eq!(
            second.query_row(EXPENSIVE, [], |row| row.get::<_, i64>(0))?,
            50_005_000
        );
        assert_eq!(work.checkpoint_ops(), 0);
        work.finish()?;
        first.busy_timeout(Duration::from_millis(31))?;
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            let _work = QueryWork::start(&first, limits)?;
            panic!("test-controlled scope unwind");
        }));
        assert!(unwind.is_err());
        assert_eq!(
            first.pragma_query_value(None, "busy_timeout", |row| row.get::<_, u32>(0))?,
            31
        );
        assert_eq!(
            first.query_row(EXPENSIVE, [], |row| row.get::<_, i64>(0))?,
            50_005_000
        );
        Ok(())
    }

    #[test]
    fn interrupted_sql_clears_hook_and_restores_lock_wait() -> Result<()> {
        let connection = QueryConnection::new(Connection::open_in_memory()?)?;
        connection.busy_timeout(Duration::from_millis(37))?;
        {
            let work = QueryWork::start(
                &connection,
                Limits {
                    wall: Duration::from_secs(1),
                    vm_ops: 2_000,
                    lock_wait: Duration::from_millis(1),
                },
            )?;
            let result = connection.query_row(
                "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000) SELECT sum(x) FROM n",
                [], |row| row.get::<_, i64>(0),
            );
            assert!(
                matches!(result, Err(rusqlite::Error::SqliteFailure(ref e, _)) if e.code == rusqlite::ErrorCode::OperationInterrupted)
            );
            assert!(work.checkpoint_ops() >= 2_000);
        }
        let total: i64 = connection.query_row("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1000) SELECT sum(x) FROM n", [], |row| row.get(0))?;
        assert_eq!(total, 500_500);
        assert_eq!(
            connection.pragma_query_value(None, "busy_timeout", |row| row.get::<_, u32>(0))?,
            37
        );
        Ok(())
    }

    #[test]
    fn deadline_and_invalid_limits_refuse_and_explicit_finish_restores() -> Result<()> {
        let connection = QueryConnection::new(Connection::open_in_memory()?)?;
        connection.busy_timeout(Duration::from_millis(29))?;
        for (wall, vm_ops) in [
            (Duration::ZERO, 1),
            (Duration::from_secs(1), 0),
            (Duration::MAX, 1),
        ] {
            assert!(
                QueryWork::start(
                    &connection,
                    Limits {
                        wall,
                        vm_ops,
                        lock_wait: Duration::ZERO
                    }
                )
                .is_err()
            );
        }
        let work = QueryWork::start(
            &connection,
            Limits {
                wall: Duration::from_nanos(1),
                vm_ops: 1_000,
                lock_wait: Duration::ZERO,
            },
        )?;
        assert!(work.check().is_err());
        work.finish()?;
        assert_eq!(
            connection.pragma_query_value(None, "busy_timeout", |row| row.get::<_, u32>(0))?,
            29
        );
        Ok(())
    }

    #[test]
    fn busy_lock_has_finite_wait_and_the_next_query_succeeds() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("locked.sqlite");
        let connection = QueryConnection::new(Connection::open(&path)?)?;
        connection.execute_batch("CREATE TABLE facts(n INTEGER); INSERT INTO facts VALUES(7)")?;
        let owner = Connection::open(&path)?;
        owner.execute_batch("BEGIN EXCLUSIVE")?;
        let work = QueryWork::start(
            &connection,
            Limits {
                wall: Duration::from_millis(100),
                vm_ops: 10_000,
                lock_wait: Duration::from_millis(1),
            },
        )?;
        let result = connection.query_row("SELECT n FROM facts", [], |row| row.get::<_, i64>(0));
        assert!(
            matches!(result, Err(rusqlite::Error::SqliteFailure(ref e, _)) if e.code == rusqlite::ErrorCode::DatabaseBusy)
        );
        work.finish()?;
        owner.execute_batch("COMMIT")?;
        assert_eq!(
            connection.query_row("SELECT n FROM facts", [], |row| row.get::<_, i64>(0))?,
            7
        );
        Ok(())
    }
}
