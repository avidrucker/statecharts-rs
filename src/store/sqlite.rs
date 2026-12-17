//! SQLite, for one machine.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{
    params, Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior,
};

use super::{
    from_db, request_json, to_db, Change, DeadLetter, Delivery, Outcome, Result, Store, StoreError,
    StoredSession,
};
use crate::machine::SendRequest;

/// How long to wait for another process.
const WAIT: Duration = Duration::from_secs(10);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS statechart_sessions (
    id       TEXT PRIMARY KEY,
    chart    TEXT NOT NULL,
    memory   TEXT NOT NULL,
    retry_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS statechart_events (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    session  TEXT NOT NULL REFERENCES statechart_sessions(id),
    due      INTEGER NOT NULL,
    source   TEXT NOT NULL,
    target   TEXT NOT NULL,
    send_id  TEXT,
    delayed  INTEGER NOT NULL,
    request  TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS statechart_events_due ON statechart_events(due, id);
CREATE INDEX IF NOT EXISTS statechart_events_session ON statechart_events(session);
CREATE TABLE IF NOT EXISTS statechart_dead_letters (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    session  TEXT NOT NULL,
    request  TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    error    TEXT NOT NULL,
    at       INTEGER NOT NULL
);
";

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Database(Box::new(e))
    }
}

/// Keeps sessions in a SQLite database. Several processes on one machine may share a file;
/// they take turns.
#[derive(Debug)]
pub struct SqliteStore {
    conn: Connection,
}

impl SqliteStore {
    /// Open or create a database file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(WAIT)?;
        let start = Instant::now();
        // Readers then don't block the writer. This alone doesn't always wait for a lock, so that
        // workers that open a new file at the same moment would fail.
        while let Err(e) = conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(())) {
            if e.sqlite_error_code() != Some(ErrorCode::DatabaseBusy) || start.elapsed() > WAIT {
                return Err(e.into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Self::new(conn)
    }

    /// A database that ends with this value, for tests.
    pub fn in_memory() -> Result<Self> {
        Self::new(Connection::open_in_memory()?)
    }

    /// Use a connection of your own. Tables are created if they are missing.
    pub fn new(conn: Connection) -> Result<Self> {
        let mut store = SqliteStore { conn };
        let tx = store.begin()?;
        tx.execute_batch(SCHEMA)?;
        tx.commit()?;
        Ok(store)
    }

    fn begin(&mut self) -> Result<Transaction<'_>> {
        // Takes the write lock at once. Waiting for it later could fail.
        Ok(self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

fn exists(tx: &Transaction<'_>, id: &str) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM statechart_sessions WHERE id = ?1)";
    Ok(tx.query_row(sql, [id], |r| r.get(0))?)
}

fn push(tx: &Transaction<'_>, session: &str, due: u64, r: &SendRequest) -> Result<()> {
    tx.execute(
        "INSERT INTO statechart_events (session, due, source, target, send_id, delayed, request)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            session,
            to_db(due),
            r.source,
            r.target,
            r.event.send_id,
            r.delay_ms > 0,
            request_json(r)?
        ],
    )?;
    Ok(())
}

fn change(tx: &Transaction<'_>, root: &str, changes: &[Change]) -> Result<()> {
    for c in changes {
        match c {
            Change::Push(due, r) => push(tx, root, *due, r)?,
            Change::Cancel { session, send_id } => {
                tx.execute(
                    "DELETE FROM statechart_events
                     WHERE session = ?1 AND source = ?2 AND send_id = ?3",
                    [root, session, send_id],
                )?;
            }
            Change::EndSession(session) => {
                tx.execute(
                    "DELETE FROM statechart_events
                     WHERE session = ?1 AND (target = ?2 OR (source = ?2 AND delayed))",
                    [root, session],
                )?;
            }
        }
    }
    Ok(())
}

impl Store for SqliteStore {
    fn create(&mut self, s: &StoredSession, changes: &[Change]) -> Result<bool> {
        let tx = self.begin()?;
        if exists(&tx, &s.id)? {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO statechart_sessions (id, chart, memory) VALUES (?1, ?2, ?3)",
            [&s.id, &s.chart, &s.memory],
        )?;
        change(&tx, &s.id, changes)?;
        tx.commit()?;
        Ok(true)
    }

    fn load(&mut self, id: &str) -> Result<Option<StoredSession>> {
        let sql = "SELECT chart, memory FROM statechart_sessions WHERE id = ?1";
        let session = |r: &rusqlite::Row<'_>| {
            Ok(StoredSession { id: id.into(), chart: r.get(0)?, memory: r.get(1)? })
        };
        Ok(self.conn.query_row(sql, [id], session).optional()?)
    }

    fn remove(&mut self, id: &str) -> Result<()> {
        let tx = self.begin()?;
        tx.execute("DELETE FROM statechart_events WHERE session = ?1", [id])?;
        tx.execute("DELETE FROM statechart_sessions WHERE id = ?1", [id])?;
        Ok(tx.commit()?)
    }

    fn push(&mut self, session: &str, due_ms: u64, request: &SendRequest) -> Result<bool> {
        let tx = self.begin()?;
        if !exists(&tx, session)? {
            return Ok(false);
        }
        push(&tx, session, due_ms, request)?;
        tx.commit()?;
        Ok(true)
    }

    fn deliver(
        &mut self,
        now_ms: u64,
        decide: &mut dyn FnMut(&Delivery) -> Outcome,
    ) -> Result<bool> {
        // Look before locking, so that idle workers don't hold up others.
        if self.next_due()?.is_none_or(|due| due > now_ms) {
            return Ok(false);
        }
        let tx = self.begin()?;
        // The first event of all sessions that may go on is also the first of its own.
        let next = tx
            .query_row(
                "SELECT e.id, e.request, e.attempts, s.id, s.chart, s.memory
                 FROM statechart_events e JOIN statechart_sessions s ON s.id = e.session
                 WHERE e.due <= ?1 AND s.retry_at <= ?1 ORDER BY e.due, e.id LIMIT 1",
                [to_db(now_ms)],
                |r| {
                    let session =
                        StoredSession { id: r.get(3)?, chart: r.get(4)?, memory: r.get(5)? };
                    let delivery = Delivery { session, request: r.get(1)?, attempts: r.get(2)? };
                    Ok((r.get::<_, i64>(0)?, delivery))
                },
            )
            .optional()?;
        let Some((event, d)) = next else { return Ok(false) };
        let session = &d.session.id;
        let outcome = decide(&d);
        let retry_at = if let Outcome::Retry(at) = outcome { at } else { 0 };
        tx.execute(
            "UPDATE statechart_sessions SET retry_at = ?2 WHERE id = ?1",
            params![session, to_db(retry_at)],
        )?;
        if let Outcome::Retry(_) = outcome {
            tx.execute(
                "UPDATE statechart_events SET attempts = attempts + 1 WHERE id = ?1",
                [event],
            )?;
        } else {
            tx.execute("DELETE FROM statechart_events WHERE id = ?1", [event])?;
        }
        match outcome {
            Outcome::Retry(_) => {}
            Outcome::Dead(error) => {
                tx.execute(
                    "INSERT INTO statechart_dead_letters (session, request, attempts, error, at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![session, d.request, d.attempts + 1, error, to_db(now_ms)],
                )?;
            }
            Outcome::Done { memory, changes } => {
                if let Some(memory) = memory {
                    tx.execute(
                        "UPDATE statechart_sessions SET memory = ?2 WHERE id = ?1",
                        [session, &memory],
                    )?;
                }
                change(&tx, session, &changes)?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    fn next_due(&mut self) -> Result<Option<u64>> {
        let sql = "SELECT MIN(MAX(e.due, s.retry_at))
                   FROM statechart_events e JOIN statechart_sessions s ON s.id = e.session";
        let due: Option<i64> = self.conn.query_row(sql, [], |r| r.get(0))?;
        Ok(due.map(from_db))
    }

    fn dead_letters(&mut self) -> Result<Vec<DeadLetter>> {
        let sql =
            "SELECT session, request, attempts, error, at FROM statechart_dead_letters ORDER BY id";
        let mut rows = self.conn.prepare(sql)?;
        let letters = rows.query_map([], |r| {
            Ok(DeadLetter {
                session: r.get(0)?,
                request: r.get(1)?,
                attempts: r.get(2)?,
                error: r.get(3)?,
                at: from_db(r.get(4)?),
            })
        })?;
        Ok(letters.collect::<rusqlite::Result<_>>()?)
    }
}
