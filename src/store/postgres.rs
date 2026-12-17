//! Postgres, for any number of workers on any number of machines.

use ::postgres::{Client, IsolationLevel, Transaction};

use super::{
    from_db, request_json, to_db, Change, DeadLetter, Delivery, Outcome, Result, Store, StoreError,
    StoredSession,
};
use crate::machine::SendRequest;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS statechart_sessions (
    id       TEXT PRIMARY KEY,
    chart    TEXT NOT NULL,
    memory   TEXT NOT NULL,
    retry_at BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS statechart_events (
    id       BIGSERIAL PRIMARY KEY,
    session  TEXT NOT NULL REFERENCES statechart_sessions(id),
    due      BIGINT NOT NULL,
    source   TEXT NOT NULL,
    target   TEXT NOT NULL,
    send_id  TEXT,
    delayed  BOOLEAN NOT NULL,
    request  TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS statechart_events_due ON statechart_events(due, id);
CREATE INDEX IF NOT EXISTS statechart_events_session ON statechart_events(session, due, id);
CREATE TABLE IF NOT EXISTS statechart_dead_letters (
    id       BIGSERIAL PRIMARY KEY,
    session  TEXT NOT NULL,
    request  TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    error    TEXT NOT NULL,
    at       BIGINT NOT NULL
);
";

impl From<::postgres::Error> for StoreError {
    fn from(e: ::postgres::Error) -> Self {
        StoreError::Database(Box::new(e))
    }
}

/// Keeps sessions in a Postgres database. Any number of workers may share it, each with its own
/// store. A worker locks the session that it delivers to, and the others pass it over.
///
/// A delivery holds its transaction open, so keep actions short. If a worker dies, the server
/// undoes its transaction, and another worker delivers the event.
pub struct PostgresStore {
    client: Client,
}

impl std::fmt::Debug for PostgresStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresStore").finish_non_exhaustive()
    }
}

impl PostgresStore {
    /// Use this connection. Tables are created if they are missing, in the first schema of its
    /// `search_path`.
    pub fn new(mut client: Client) -> Result<Self> {
        let mut tx = client.transaction()?;
        // Two workers that create the tables at once would get in each other's way.
        tx.batch_execute("SELECT pg_advisory_xact_lock(hashtext('statechart_sessions'))")?;
        tx.batch_execute(SCHEMA)?;
        tx.commit()?;
        Ok(PostgresStore { client })
    }
}

fn push(tx: &mut Transaction<'_>, session: &str, due: u64, r: &SendRequest) -> Result<bool> {
    let rows = tx.execute(
        "INSERT INTO statechart_events (session, due, source, target, send_id, delayed, request)
         SELECT id, $2, $3, $4, $5, $6, $7 FROM statechart_sessions WHERE id = $1",
        &[
            &session,
            &to_db(due),
            &r.source,
            &r.target,
            &r.event.send_id,
            &(r.delay_ms > 0),
            &request_json(r)?,
        ],
    )?;
    Ok(rows == 1)
}

fn change(tx: &mut Transaction<'_>, root: &str, changes: &[Change]) -> Result<()> {
    for c in changes {
        match c {
            Change::Push(due, r) => {
                push(tx, root, *due, r)?;
            }
            Change::Cancel { session, send_id } => {
                tx.execute(
                    "DELETE FROM statechart_events
                     WHERE session = $1 AND source = $2 AND send_id = $3",
                    &[&root, session, send_id],
                )?;
            }
            Change::EndSession(session) => {
                tx.execute(
                    "DELETE FROM statechart_events
                     WHERE session = $1 AND (target = $2 OR (source = $2 AND delayed))",
                    &[&root, session],
                )?;
            }
        }
    }
    Ok(())
}

impl Store for PostgresStore {
    fn create(&mut self, s: &StoredSession, changes: &[Change]) -> Result<bool> {
        let mut tx = self.client.transaction()?;
        let rows = tx.execute(
            "INSERT INTO statechart_sessions (id, chart, memory) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
            &[&s.id, &s.chart, &s.memory],
        )?;
        if rows == 0 {
            return Ok(false);
        }
        change(&mut tx, &s.id, changes)?;
        tx.commit()?;
        Ok(true)
    }

    fn load(&mut self, id: &str) -> Result<Option<StoredSession>> {
        let sql = "SELECT chart, memory FROM statechart_sessions WHERE id = $1";
        let row = self.client.query_opt(sql, &[&id])?;
        Ok(row.map(|r| StoredSession { id: id.into(), chart: r.get(0), memory: r.get(1) }))
    }

    fn remove(&mut self, id: &str) -> Result<()> {
        let mut tx = self.client.transaction()?;
        // Waits for a delivery that is under way, and holds off senders.
        tx.execute("SELECT 1 FROM statechart_sessions WHERE id = $1 FOR UPDATE", &[&id])?;
        tx.execute("DELETE FROM statechart_events WHERE session = $1", &[&id])?;
        tx.execute("DELETE FROM statechart_sessions WHERE id = $1", &[&id])?;
        Ok(tx.commit()?)
    }

    fn push(&mut self, session: &str, due_ms: u64, request: &SendRequest) -> Result<bool> {
        let mut tx = self.client.transaction()?;
        let found = push(&mut tx, session, due_ms, request)?;
        tx.commit()?;
        Ok(found)
    }

    fn deliver(
        &mut self,
        now_ms: u64,
        decide: &mut dyn FnMut(&Delivery) -> Outcome,
    ) -> Result<bool> {
        let now = to_db(now_ms);
        loop {
            // Each statement has to see what others committed before it.
            let level = IsolationLevel::ReadCommitted;
            let mut tx = self.client.build_transaction().isolation_level(level).start()?;
            // Lock the session of the first event that may be delivered. This only finds the
            // session: another worker may have finished with that event a moment ago, which a
            // statement that started before can't see.
            let found = tx.query_opt(
                "SELECT s.id FROM statechart_events e
                 JOIN statechart_sessions s ON s.id = e.session
                 WHERE e.due <= $1 AND s.retry_at <= $1
                 ORDER BY e.due, e.id LIMIT 1 FOR NO KEY UPDATE OF s SKIP LOCKED",
                &[&now],
            )?;
            let Some(found) = found else { return Ok(false) };
            let id: String = found.get(0);
            // From here on nobody else changes the session, so this sees its present state.
            let next = tx.query_opt(
                "SELECT e.id, e.request, e.attempts, s.chart, s.memory
                 FROM statechart_events e JOIN statechart_sessions s ON s.id = e.session
                 WHERE s.id = $2 AND e.due <= $1 AND s.retry_at <= $1
                 ORDER BY e.due, e.id LIMIT 1",
                &[&now, &id],
            )?;
            let Some(r) = next else { continue };
            let event: i64 = r.get(0);
            let attempts: i32 = r.get(2);
            let session = StoredSession { id, chart: r.get(3), memory: r.get(4) };
            let d = Delivery { session, request: r.get(1), attempts: attempts.unsigned_abs() };
            let id = &d.session.id;
            let outcome = decide(&d);
            let retry_at = if let Outcome::Retry(at) = outcome { at } else { 0 };
            tx.execute(
                "UPDATE statechart_sessions SET retry_at = $2 WHERE id = $1",
                &[id, &to_db(retry_at)],
            )?;
            if let Outcome::Retry(_) = outcome {
                let sql = "UPDATE statechart_events SET attempts = attempts + 1 WHERE id = $1";
                tx.execute(sql, &[&event])?;
            } else {
                tx.execute("DELETE FROM statechart_events WHERE id = $1", &[&event])?;
            }
            match outcome {
                Outcome::Retry(_) => {}
                Outcome::Dead(error) => {
                    tx.execute(
                        "INSERT INTO statechart_dead_letters (session, request, attempts, error, at)
                         VALUES ($1, $2, $3, $4, $5)",
                        &[id, &d.request, &(attempts + 1), &error.replace('\0', ""), &now],
                    )?;
                }
                Outcome::Done { memory, changes } => {
                    if let Some(memory) = memory {
                        let sql = "UPDATE statechart_sessions SET memory = $2 WHERE id = $1";
                        tx.execute(sql, &[id, &memory])?;
                    }
                    change(&mut tx, id, &changes)?;
                }
            }
            tx.commit()?;
            return Ok(true);
        }
    }

    fn next_due(&mut self) -> Result<Option<u64>> {
        let sql = "SELECT MIN(GREATEST(e.due, s.retry_at))
                   FROM statechart_events e JOIN statechart_sessions s ON s.id = e.session";
        let due: Option<i64> = self.client.query_one(sql, &[])?.get(0);
        Ok(due.map(from_db))
    }

    fn dead_letters(&mut self) -> Result<Vec<DeadLetter>> {
        let sql =
            "SELECT session, request, attempts, error, at FROM statechart_dead_letters ORDER BY id";
        let letter = |r: &::postgres::Row| DeadLetter {
            session: r.get(0),
            request: r.get(1),
            attempts: r.get::<_, i32>(2).unsigned_abs(),
            error: r.get(3),
            at: from_db(r.get(4)),
        };
        Ok(self.client.query(sql, &[])?.iter().map(letter).collect())
    }
}
