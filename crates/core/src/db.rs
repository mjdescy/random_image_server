use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use parking_lot::{Mutex, MutexGuard};
use rusqlite::{params, Connection, OptionalExtension};

use crate::{Error, Result};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    is_admin INTEGER NOT NULL DEFAULT 0,
    fit_mode TEXT NOT NULL DEFAULT 'contain',
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    token TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS images (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL UNIQUE,
    library TEXT NOT NULL,
    mtime INTEGER NOT NULL,
    size INTEGER NOT NULL,
    added_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_images_library ON images(library);

CREATE TABLE IF NOT EXISTS user_order (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    PRIMARY KEY (user_id, image_id),
    UNIQUE (user_id, position)
);

CREATE INDEX IF NOT EXISTS idx_user_order_position ON user_order(user_id, position);

CREATE TABLE IF NOT EXISTS user_disabled_libraries (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    library TEXT NOT NULL,
    PRIMARY KEY (user_id, library)
);

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// A user account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub fit_mode: String,
    pub created_at: i64,
}

/// Metadata for a stored image path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRecord {
    pub id: i64,
    pub path: String,
    pub library: String,
    pub mtime: i64,
    pub size: i64,
    pub added_at: i64,
}

/// SQLite-backed store shared by the web server and the scanner daemon.
///
/// Cloning a `Database` shares the same connection behind a mutex.
#[derive(Clone)]
pub struct Database {
    pub(crate) conn: Arc<Mutex<Connection>>,
}

impl Database {
    /// Open (or create) the SQLite database at `path`, creating parent
    /// directories if needed.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// Open a fresh in-memory database. Primarily useful for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock()
    }

    fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<User> {
        Ok(User {
            id: row.get(0)?,
            username: row.get(1)?,
            is_admin: row.get::<_, i64>(2)? != 0,
            fit_mode: row.get(3)?,
            created_at: row.get(4)?,
        })
    }

    /// Whether an administrator account has been created.
    pub fn has_admin(&self) -> Result<bool> {
        let conn = self.lock();
        let exists: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE is_admin = 1)",
            [],
            |r| r.get(0),
        )?;
        Ok(exists != 0)
    }

    /// Number of administrator accounts.
    pub fn count_admins(&self) -> Result<i64> {
        let conn = self.lock();
        Ok(
            conn.query_row("SELECT COUNT(*) FROM users WHERE is_admin = 1", [], |r| {
                r.get(0)
            })?,
        )
    }

    fn insert_user(
        conn: &Connection,
        username: &str,
        password_hash: &str,
        is_admin: bool,
    ) -> Result<User> {
        let exists: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?1)",
            params![username],
            |r| r.get(0),
        )?;
        if exists != 0 {
            return Err(Error::Conflict(format!(
                "username '{username}' is already taken"
            )));
        }
        let created_at = Utc::now().timestamp();
        conn.execute(
            "INSERT INTO users (username, password_hash, is_admin, fit_mode, created_at)
             VALUES (?1, ?2, ?3, 'contain', ?4)",
            params![username, password_hash, is_admin as i64, created_at],
        )?;
        Ok(User {
            id: conn.last_insert_rowid(),
            username: username.to_string(),
            is_admin,
            fit_mode: "contain".to_string(),
            created_at,
        })
    }

    /// Create a user account.
    pub fn create_user(&self, username: &str, password_hash: &str, is_admin: bool) -> Result<User> {
        let conn = self.lock();
        Self::insert_user(&conn, username, password_hash, is_admin)
    }

    /// Atomically create the first administrator, failing if one already
    /// exists. Used by the first-visit setup flow.
    pub fn create_admin_if_none(&self, username: &str, password_hash: &str) -> Result<User> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let has_admin: i64 = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE is_admin = 1)",
            [],
            |r| r.get(0),
        )?;
        if has_admin != 0 {
            return Err(Error::Conflict(
                "an administrator account already exists".to_string(),
            ));
        }
        let user = Self::insert_user(&tx, username, password_hash, true)?;
        tx.commit()?;
        Ok(user)
    }

    /// Fetch a user by id.
    pub fn get_user(&self, id: i64) -> Result<Option<User>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, username, is_admin, fit_mode, created_at FROM users WHERE id = ?1",
            params![id],
            Self::row_to_user,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Fetch a user together with the stored password hash (for login).
    pub fn get_user_auth(&self, username: &str) -> Result<Option<(User, String)>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, username, is_admin, fit_mode, created_at, password_hash
             FROM users WHERE username = ?1",
            params![username],
            |row| Ok((Self::row_to_user(row)?, row.get(5)?)),
        )
        .optional()
        .map_err(Into::into)
    }

    /// List all users ordered by id.
    pub fn list_users(&self) -> Result<Vec<User>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, username, is_admin, fit_mode, created_at FROM users ORDER BY id",
        )?;
        let rows = stmt.query_map([], Self::row_to_user)?;
        let mut users = Vec::new();
        for row in rows {
            users.push(row?);
        }
        Ok(users)
    }

    /// Delete a user by id. Refuses to delete the last administrator.
    /// Returns `true` if a user was removed.
    pub fn delete_user(&self, id: i64) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let is_admin: Option<i64> = tx
            .query_row(
                "SELECT is_admin FROM users WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(is_admin) = is_admin else {
            return Ok(false);
        };
        if is_admin != 0 {
            let admins: i64 =
                tx.query_row("SELECT COUNT(*) FROM users WHERE is_admin = 1", [], |r| {
                    r.get(0)
                })?;
            if admins <= 1 {
                return Err(Error::Conflict(
                    "cannot delete the last administrator account".to_string(),
                ));
            }
        }
        tx.execute("DELETE FROM users WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(true)
    }

    /// Store a session token for a user.
    pub fn create_session(&self, token: &str, user_id: i64, expires_at: i64) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR REPLACE INTO sessions (token, user_id, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![token, user_id, expires_at, Utc::now().timestamp()],
        )?;
        Ok(())
    }

    /// Look up the user owning a non-expired session token.
    pub fn get_session_user(&self, token: &str, now: i64) -> Result<Option<User>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT u.id, u.username, u.is_admin, u.fit_mode, u.created_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token = ?1 AND s.expires_at > ?2",
            params![token, now],
            Self::row_to_user,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Delete a session token. Returns `true` if it existed.
    pub fn delete_session(&self, token: &str) -> Result<bool> {
        let conn = self.lock();
        let changed = conn.execute("DELETE FROM sessions WHERE token = ?1", params![token])?;
        Ok(changed > 0)
    }

    /// Remove expired sessions and return how many were deleted.
    pub fn cleanup_expired_sessions(&self, now: i64) -> Result<usize> {
        let conn = self.lock();
        let changed = conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now])?;
        Ok(changed)
    }

    /// Read a metadata value.
    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.lock();
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(Into::into)
    }

    /// Write a metadata value.
    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Look up image metadata by id.
    pub fn get_image(&self, id: i64) -> Result<Option<ImageRecord>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, path, library, mtime, size, added_at FROM images WHERE id = ?1",
            params![id],
            |row| {
                Ok(ImageRecord {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    library: row.get(2)?,
                    mtime: row.get(3)?,
                    size: row.get(4)?,
                    added_at: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Names of libraries explicitly disabled by a user, sorted.
    pub fn disabled_libraries(&self, user_id: i64) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT library FROM user_disabled_libraries WHERE user_id = ?1 ORDER BY library",
        )?;
        let rows = stmt.query_map(params![user_id], |r| r.get(0))?;
        let mut libraries = Vec::new();
        for row in rows {
            libraries.push(row?);
        }
        Ok(libraries)
    }

    /// Ordered image ids for a user, excluding disabled libraries.
    pub fn ordered_image_ids(&self, user_id: i64) -> Result<Vec<i64>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT o.image_id
             FROM user_order o
             JOIN images i ON i.id = o.image_id
             WHERE o.user_id = ?1
               AND NOT EXISTS (
                   SELECT 1 FROM user_disabled_libraries d
                   WHERE d.user_id = o.user_id AND d.library = i.library
               )
             ORDER BY o.position ASC",
        )?;
        let rows = stmt.query_map(params![user_id], |r| r.get(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Database {
        Database::open_in_memory().unwrap()
    }

    #[test]
    fn open_creates_file_and_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("test.db");
        let db = Database::open(&path).unwrap();
        assert!(path.exists());
        assert!(!db.has_admin().unwrap());
    }

    #[test]
    fn admin_creation_is_unique() {
        let db = memory_db();
        assert!(!db.has_admin().unwrap());
        let admin = db.create_admin_if_none("admin", "hash1").unwrap();
        assert!(admin.is_admin);
        assert_eq!(admin.fit_mode, "contain");
        assert!(db.has_admin().unwrap());
        assert_eq!(db.count_admins().unwrap(), 1);
        assert!(matches!(
            db.create_admin_if_none("other", "hash2"),
            Err(Error::Conflict(_))
        ));
    }

    #[test]
    fn create_user_and_queries() {
        let db = memory_db();
        let alice = db.create_user("alice", "h1", false).unwrap();
        let bob = db.create_user("bob", "h2", true).unwrap();
        assert!(!alice.is_admin);
        assert!(bob.is_admin);
        assert!(matches!(
            db.create_user("alice", "h3", false),
            Err(Error::Conflict(_))
        ));
        assert_eq!(db.get_user(alice.id).unwrap().unwrap(), alice);
        assert!(db.get_user(9999).unwrap().is_none());
        let (fetched, hash) = db.get_user_auth("alice").unwrap().unwrap();
        assert_eq!(fetched, alice);
        assert_eq!(hash, "h1");
        assert!(db.get_user_auth("nobody").unwrap().is_none());
        let users = db.list_users().unwrap();
        assert_eq!(users, vec![alice, bob]);
        assert_eq!(db.count_admins().unwrap(), 1);
    }

    #[test]
    fn delete_user_rules() {
        let db = memory_db();
        let admin = db.create_admin_if_none("admin", "h").unwrap();
        let user = db.create_user("alice", "h", false).unwrap();
        assert!(!db.delete_user(9999).unwrap());
        // The only admin cannot be removed.
        assert!(matches!(db.delete_user(admin.id), Err(Error::Conflict(_))));
        assert!(db.delete_user(user.id).unwrap());
        assert!(db.get_user(user.id).unwrap().is_none());
        // With two admins, one can be removed.
        let admin2 = db.create_user("admin2", "h", true).unwrap();
        assert!(db.delete_user(admin2.id).unwrap());
        assert_eq!(db.count_admins().unwrap(), 1);
    }

    #[test]
    fn sessions_lifecycle() {
        let db = memory_db();
        let user = db.create_user("alice", "h", false).unwrap();
        db.create_session("tok1", user.id, 1000).unwrap();
        assert_eq!(db.get_session_user("tok1", 999).unwrap().unwrap(), user);
        assert!(db.get_session_user("tok1", 1000).unwrap().is_none());
        assert!(db.get_session_user("missing", 500).unwrap().is_none());
        assert_eq!(db.cleanup_expired_sessions(1000).unwrap(), 1);
        assert!(db.get_session_user("tok1", 500).unwrap().is_none());

        db.create_session("tok2", user.id, 5000).unwrap();
        assert!(db.delete_session("tok2").unwrap());
        assert!(!db.delete_session("tok2").unwrap());
    }

    #[test]
    fn meta_round_trip() {
        let db = memory_db();
        assert!(db.get_meta("k").unwrap().is_none());
        db.set_meta("k", "v1").unwrap();
        assert_eq!(db.get_meta("k").unwrap().as_deref(), Some("v1"));
        db.set_meta("k", "v2").unwrap();
        assert_eq!(db.get_meta("k").unwrap().as_deref(), Some("v2"));
    }

    #[test]
    fn images_and_ordered_image_ids() {
        let db = memory_db();
        let user = db.create_user("alice", "h", false).unwrap();
        {
            let conn = db.lock();
            conn.execute(
                "INSERT INTO images (id, path, library, mtime, size, added_at)
                 VALUES (1, '/a.jpg', 'lib', 10, 20, 30)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO images (id, path, library, mtime, size, added_at)
                 VALUES (2, '/b.jpg', 'lib2', 11, 21, 31)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO user_order (user_id, image_id, position) VALUES (?1, 2, 1), (?1, 1, 5)",
                params![user.id],
            )
            .unwrap();
        }
        let record = db.get_image(1).unwrap().unwrap();
        assert_eq!(record.path, "/a.jpg");
        assert_eq!(record.library, "lib");
        assert_eq!(record.mtime, 10);
        assert_eq!(record.size, 20);
        assert_eq!(record.added_at, 30);
        assert!(db.get_image(99).unwrap().is_none());

        // Ordered by position (2 comes before 1 even though its id is larger).
        assert_eq!(db.ordered_image_ids(user.id).unwrap(), vec![2, 1]);
        // Disabling a library hides its images from the query as a safeguard.
        {
            let conn = db.lock();
            conn.execute(
                "INSERT INTO user_disabled_libraries (user_id, library) VALUES (?1, 'lib')",
                params![user.id],
            )
            .unwrap();
        }
        assert_eq!(db.ordered_image_ids(user.id).unwrap(), vec![2]);
        assert_eq!(
            db.disabled_libraries(user.id).unwrap(),
            vec!["lib".to_string()]
        );
        assert!(db.disabled_libraries(9999).unwrap().is_empty());
    }
}
