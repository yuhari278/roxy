//! Message counts in SQLite: one row per (server, user, day).
//!
//! Totals, weekly and daily numbers and ranks are all sums over that one table,
//! which is plenty fast for a friends' server.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

pub struct Db {
    conn: Mutex<Connection>,
}

/// Discord IDs fit in an i64, which is what SQLite stores.
fn id(v: u64) -> i64 {
    v as i64
}

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS messages (
                 guild_id INTEGER NOT NULL,
                 user_id  INTEGER NOT NULL,
                 day      TEXT    NOT NULL,  -- YYYY-MM-DD in the configured timezone
                 count    INTEGER NOT NULL,
                 PRIMARY KEY (guild_id, user_id, day)
             );
             CREATE INDEX IF NOT EXISTS messages_by_day ON messages (guild_id, day);
             -- First message the bot counted live in each server. Backfill only counts older ones.
             CREATE TABLE IF NOT EXISTS guild_meta (
                 guild_id          INTEGER PRIMARY KEY,
                 tracking_since_id INTEGER NOT NULL
             );
             -- How far back backfill got in each channel/thread, so it can resume and never double count.
             CREATE TABLE IF NOT EXISTS backfill_progress (
                 guild_id   INTEGER NOT NULL,
                 channel_id INTEGER NOT NULL,
                 oldest_id  INTEGER NOT NULL,  -- every message older than the cutoff down to this is counted
                 finished   INTEGER NOT NULL,  -- 1 = reached the start of the channel
                 PRIMARY KEY (guild_id, channel_id)
             );",
        )?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock can't leave SQLite in a bad state, so ignore poisoning.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts one message and returns the user's new all-time total.
    pub fn record_message(&self, guild: u64, user: u64, day: &str) -> rusqlite::Result<u64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO messages (guild_id, user_id, day, count) VALUES (?1, ?2, ?3, 1)
             ON CONFLICT (guild_id, user_id, day) DO UPDATE SET count = count + 1",
            params![id(guild), id(user), day],
        )?;
        conn.query_row(
            "SELECT SUM(count) FROM messages WHERE guild_id = ?1 AND user_id = ?2",
            params![id(guild), id(user)],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as u64)
    }

    /// Remembers `message_id` as the point where live counting began in `guild` (first call wins)
    /// and returns the stored point. Backfill counts only messages older than it.
    pub fn tracking_since(&self, guild: u64, message_id: u64) -> rusqlite::Result<u64> {
        let conn = self.conn();
        conn.execute(
            "INSERT OR IGNORE INTO guild_meta (guild_id, tracking_since_id) VALUES (?1, ?2)",
            params![id(guild), id(message_id)],
        )?;
        conn.query_row(
            "SELECT tracking_since_id FROM guild_meta WHERE guild_id = ?1",
            params![id(guild)],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as u64)
    }

    /// Where backfill stopped in a channel: `(oldest counted message id, finished)`.
    pub fn backfill_state(&self, guild: u64, channel: u64) -> rusqlite::Result<Option<(u64, bool)>> {
        self.conn()
            .query_row(
                "SELECT oldest_id, finished FROM backfill_progress WHERE guild_id = ?1 AND channel_id = ?2",
                params![id(guild), id(channel)],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, bool>(1)?)),
            )
            .optional()
    }

    /// Adds one page of history and moves the channel's resume point, in a single transaction,
    /// so a crash or restart can never count the same page twice.
    /// `counts` holds `((user_id, day), messages)`.
    pub fn apply_backfill_page(
        &self,
        guild: u64,
        channel: u64,
        counts: &[((u64, String), u64)],
        oldest_id: u64,
        finished: bool,
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut add = tx.prepare_cached(
                "INSERT INTO messages (guild_id, user_id, day, count) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (guild_id, user_id, day) DO UPDATE SET count = count + excluded.count",
            )?;
            for ((user, day), n) in counts {
                add.execute(params![id(guild), id(*user), day, *n as i64])?;
            }
            tx.execute(
                "INSERT INTO backfill_progress (guild_id, channel_id, oldest_id, finished) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (guild_id, channel_id) DO UPDATE SET oldest_id = ?3, finished = ?4",
                params![id(guild), id(channel), id(oldest_id), finished],
            )?;
        }
        tx.commit()
    }

    /// A user's messages since `since` (inclusive, YYYY-MM-DD), or all time if `None`.
    pub fn user_count(&self, guild: u64, user: u64, since: Option<&str>) -> rusqlite::Result<u64> {
        self.conn()
            .query_row(
                "SELECT COALESCE(SUM(count), 0) FROM messages
                 WHERE guild_id = ?1 AND user_id = ?2 AND day >= COALESCE(?3, '')",
                params![id(guild), id(user), since],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
    }

    /// `(rank, number of ranked users)` for the period, or `None` if the user has no messages in it.
    pub fn rank(&self, guild: u64, user: u64, since: Option<&str>) -> rusqlite::Result<Option<(u64, u64)>> {
        let conn = self.conn();
        let rank = conn
            .query_row(
                "SELECT rank FROM (
                     SELECT user_id, RANK() OVER (ORDER BY SUM(count) DESC) AS rank
                     FROM messages WHERE guild_id = ?1 AND day >= COALESCE(?3, '')
                     GROUP BY user_id
                 ) WHERE user_id = ?2",
                params![id(guild), id(user), since],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let Some(rank) = rank else { return Ok(None) };
        let total: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT user_id) FROM messages WHERE guild_id = ?1 AND day >= COALESCE(?2, '')",
            params![id(guild), since],
            |r| r.get(0),
        )?;
        Ok(Some((rank as u64, total as u64)))
    }

    /// Top `limit` users as `(user_id, messages)`, most active first.
    pub fn top(&self, guild: u64, since: Option<&str>, limit: u32) -> rusqlite::Result<Vec<(u64, u64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT user_id, SUM(count) AS total FROM messages
             WHERE guild_id = ?1 AND day >= COALESCE(?2, '')
             GROUP BY user_id ORDER BY total DESC, user_id LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![id(guild), since, limit], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })?;
        rows.collect()
    }

    /// Everyone's messages in the period added up.
    pub fn server_count(&self, guild: u64, since: Option<&str>) -> rusqlite::Result<u64> {
        self.conn()
            .query_row(
                "SELECT COALESCE(SUM(count), 0) FROM messages WHERE guild_id = ?1 AND day >= COALESCE(?2, '')",
                params![id(guild), since],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1;

    fn seeded() -> Db {
        let db = Db::in_memory().unwrap();
        // user 10: 3 old + 2 today, user 20: 4 today, user 30: 1 old, other server ignored
        for _ in 0..3 {
            db.record_message(G, 10, "2026-01-01").unwrap();
        }
        for _ in 0..2 {
            db.record_message(G, 10, "2026-12-05").unwrap();
        }
        for _ in 0..4 {
            db.record_message(G, 20, "2026-12-05").unwrap();
        }
        db.record_message(G, 30, "2026-01-02").unwrap();
        db.record_message(2, 10, "2026-12-05").unwrap();
        db
    }

    #[test]
    fn record_returns_running_total() {
        let db = Db::in_memory().unwrap();
        assert_eq!(db.record_message(G, 10, "2026-12-01").unwrap(), 1);
        assert_eq!(db.record_message(G, 10, "2026-12-02").unwrap(), 2);
    }

    #[test]
    fn counts_by_period() {
        let db = seeded();
        assert_eq!(db.user_count(G, 10, None).unwrap(), 5);
        assert_eq!(db.user_count(G, 10, Some("2026-12-05")).unwrap(), 2);
        assert_eq!(db.user_count(G, 99, None).unwrap(), 0);
        assert_eq!(db.server_count(G, None).unwrap(), 10);
        assert_eq!(db.server_count(G, Some("2026-12-05")).unwrap(), 6);
    }

    #[test]
    fn tracking_since_keeps_first() {
        let db = Db::in_memory().unwrap();
        assert_eq!(db.tracking_since(G, 500).unwrap(), 500);
        assert_eq!(db.tracking_since(G, 900).unwrap(), 500);
        assert_eq!(db.tracking_since(2, 900).unwrap(), 900);
    }

    #[test]
    fn backfill_pages_add_up_and_resume() {
        let db = seeded();
        assert_eq!(db.backfill_state(G, 7).unwrap(), None);
        let page = vec![((10, "2025-06-01".to_string()), 3), ((40, "2025-06-01".to_string()), 2)];
        db.apply_backfill_page(G, 7, &page, 1234, false).unwrap();
        assert_eq!(db.backfill_state(G, 7).unwrap(), Some((1234, false)));
        assert_eq!(db.user_count(G, 10, None).unwrap(), 8);
        assert_eq!(db.user_count(G, 40, None).unwrap(), 2);
        // Same user and day again merges into the existing row.
        db.apply_backfill_page(G, 7, &[((40, "2025-06-01".to_string()), 1)], 1000, true).unwrap();
        assert_eq!(db.user_count(G, 40, None).unwrap(), 3);
        assert_eq!(db.backfill_state(G, 7).unwrap(), Some((1000, true)));
    }

    #[test]
    fn ranking() {
        let db = seeded();
        assert_eq!(db.top(G, None, 10).unwrap(), vec![(10, 5), (20, 4), (30, 1)]);
        assert_eq!(db.top(G, Some("2026-12-05"), 1).unwrap(), vec![(20, 4)]);
        assert_eq!(db.rank(G, 10, None).unwrap(), Some((1, 3)));
        assert_eq!(db.rank(G, 10, Some("2026-12-05")).unwrap(), Some((2, 2)));
        assert_eq!(db.rank(G, 30, Some("2026-12-05")).unwrap(), None);
    }
}
