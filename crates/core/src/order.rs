use std::collections::HashSet;

use chrono::{DateTime, NaiveDate, NaiveTime, TimeZone};
use rand::seq::SliceRandom;
use rand::Rng;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::db::Database;
use crate::{Error, Result};

/// Metadata key holding the date (`YYYY-MM-DD`) of the last daily shuffle.
pub const LAST_SHUFFLE_META_KEY: &str = "last_shuffle_date";

/// Fit modes supported by the viewer.
pub const FIT_MODES: [&str; 2] = ["contain", "cover"];

/// Shuffle a slice of image ids in place using the supplied RNG.
pub fn shuffle_ids<R: Rng + ?Sized>(ids: &mut [i64], rng: &mut R) {
    ids.shuffle(rng);
}

pub(crate) fn disabled_libraries(
    conn: &rusqlite::Connection,
    user_id: i64,
) -> Result<HashSet<String>> {
    let mut stmt =
        conn.prepare("SELECT library FROM user_disabled_libraries WHERE user_id = ?1")?;
    let rows = stmt.query_map(params![user_id], |r| r.get::<_, String>(0))?;
    let mut set = HashSet::new();
    for row in rows {
        set.insert(row?);
    }
    Ok(set)
}

fn eligible_image_ids(conn: &rusqlite::Connection, user_id: i64) -> Result<Vec<i64>> {
    let disabled = disabled_libraries(conn, user_id)?;
    let mut stmt = conn.prepare("SELECT id, library FROM images ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut ids = Vec::new();
    for row in rows {
        let (id, library) = row?;
        if !disabled.contains(&library) {
            ids.push(id);
        }
    }
    Ok(ids)
}

pub(crate) fn regenerate_user_order_tx<R: Rng + ?Sized>(
    tx: &Transaction<'_>,
    user_id: i64,
    rng: &mut R,
) -> Result<Vec<i64>> {
    let mut ids = eligible_image_ids(tx, user_id)?;
    shuffle_ids(&mut ids, rng);
    tx.execute(
        "DELETE FROM user_order WHERE user_id = ?1",
        params![user_id],
    )?;
    {
        let mut stmt =
            tx.prepare("INSERT INTO user_order (user_id, image_id, position) VALUES (?1, ?2, ?3)")?;
        for (position, id) in ids.iter().enumerate() {
            stmt.execute(params![user_id, id, position as i64])?;
        }
    }
    Ok(ids)
}

/// Regenerate one user's randomized display order from all images that
/// belong to libraries the user has enabled.
pub fn regenerate_user_order(db: &Database, user_id: i64) -> Result<Vec<i64>> {
    let mut conn = db.lock();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let exists: Option<i64> = tx
        .query_row(
            "SELECT id FROM users WHERE id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound(format!("user {user_id}")));
    }
    let mut rng = rand::thread_rng();
    let ids = regenerate_user_order_tx(&tx, user_id, &mut rng)?;
    tx.commit()?;
    Ok(ids)
}

/// Regenerate the randomized display order of every user. Returns the
/// number of users whose order was regenerated.
pub fn regenerate_all_orders(db: &Database) -> Result<usize> {
    let mut conn = db.lock();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let user_ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM users ORDER BY id")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        ids
    };
    let mut rng = rand::thread_rng();
    for user_id in &user_ids {
        regenerate_user_order_tx(&tx, *user_id, &mut rng)?;
    }
    tx.commit()?;
    Ok(user_ids.len())
}

/// Update a user's image settings (fit mode and disabled libraries) and
/// regenerate that user's order atomically.
pub fn update_user_settings(
    db: &Database,
    user_id: i64,
    fit_mode: &str,
    disabled_libraries: &[String],
) -> Result<Vec<i64>> {
    if !FIT_MODES.contains(&fit_mode) {
        return Err(Error::InvalidInput(format!(
            "fit_mode must be one of {:?}",
            FIT_MODES
        )));
    }
    let mut conn = db.lock();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let exists: Option<i64> = tx
        .query_row(
            "SELECT id FROM users WHERE id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound(format!("user {user_id}")));
    }
    tx.execute(
        "UPDATE users SET fit_mode = ?1 WHERE id = ?2",
        params![fit_mode, user_id],
    )?;
    tx.execute(
        "DELETE FROM user_disabled_libraries WHERE user_id = ?1",
        params![user_id],
    )?;
    {
        let mut stmt = tx.prepare(
            "INSERT OR IGNORE INTO user_disabled_libraries (user_id, library) VALUES (?1, ?2)",
        )?;
        for library in disabled_libraries {
            stmt.execute(params![user_id, library])?;
        }
    }
    let mut rng = rand::thread_rng();
    let ids = regenerate_user_order_tx(&tx, user_id, &mut rng)?;
    tx.commit()?;
    Ok(ids)
}

/// Decide whether the daily order regeneration should run.
///
/// The shuffle happens once per day at `scheduled` local time. `last` is
/// the stored `YYYY-MM-DD` date of the previous shuffle, if any.
pub fn should_run_daily_shuffle<Tz: TimeZone>(
    last: Option<&str>,
    now: &DateTime<Tz>,
    scheduled: NaiveTime,
) -> bool {
    let today = now.date_naive();
    let scheduled_today = today.and_time(scheduled);
    if now.naive_local() < scheduled_today {
        return false;
    }
    !matches!(
        last.and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()),
        Some(last_date) if last_date >= today
    )
}

/// Run the daily order regeneration if it is due at `now`, recording the
/// date in the database. Returns `true` if a shuffle was performed.
pub fn maybe_run_daily_shuffle<Tz: TimeZone>(
    db: &Database,
    scheduled: NaiveTime,
    now: &DateTime<Tz>,
) -> Result<bool> {
    let last = db.get_meta(LAST_SHUFFLE_META_KEY)?;
    if !should_run_daily_shuffle(last.as_deref(), now, scheduled) {
        return Ok(false);
    }
    regenerate_all_orders(db)?;
    let today = now.date_naive().format("%Y-%m-%d").to_string();
    db.set_meta(LAST_SHUFFLE_META_KEY, &today)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDate, TimeZone};
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use rusqlite::Connection;

    fn insert_image(conn: &Connection, path: &str, library: &str) -> i64 {
        conn.execute(
            "INSERT INTO images (path, library, mtime, size, added_at) VALUES (?1, ?2, 1, 1, 1)",
            params![path, library],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn setup_db() -> (Database, i64, Vec<i64>) {
        let db = Database::open_in_memory().unwrap();
        let user = db.create_user("alice", "h", false).unwrap();
        let ids = {
            let conn = db.lock();
            vec![
                insert_image(&conn, "/a.jpg", "l1"),
                insert_image(&conn, "/b.jpg", "l2"),
                insert_image(&conn, "/c.jpg", "l1"),
                insert_image(&conn, "/d.jpg", "l2"),
            ]
        };
        (db, user.id, ids)
    }

    #[test]
    fn shuffle_ids_preserves_elements() {
        let mut rng = StdRng::seed_from_u64(42);
        let mut ids = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let mut sorted = ids.clone();
        shuffle_ids(&mut ids, &mut rng);
        sorted.sort_unstable();
        let mut result = ids.clone();
        result.sort_unstable();
        assert_eq!(result, sorted);
    }

    #[test]
    fn regenerate_user_order_respects_disabled_libraries() {
        let (db, user_id, ids) = setup_db();
        {
            let conn = db.lock();
            conn.execute(
                "INSERT INTO user_disabled_libraries (user_id, library) VALUES (?1, 'l2')",
                params![user_id],
            )
            .unwrap();
        }
        let order = regenerate_user_order(&db, user_id).unwrap();
        assert_eq!(order.len(), 2);
        assert!(order.contains(&ids[0]));
        assert!(order.contains(&ids[2]));
        assert_eq!(db.ordered_image_ids(user_id).unwrap(), order);
    }

    #[test]
    fn regenerate_user_order_missing_user() {
        let db = Database::open_in_memory().unwrap();
        assert!(matches!(
            regenerate_user_order(&db, 123),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn regenerate_all_orders_handles_all_users() {
        let (db, user_id, ids) = setup_db();
        let user2 = db.create_user("bob", "h", false).unwrap();
        {
            let conn = db.lock();
            conn.execute(
                "INSERT INTO user_disabled_libraries (user_id, library) VALUES (?1, 'l1')",
                params![user2.id],
            )
            .unwrap();
        }
        let count = regenerate_all_orders(&db).unwrap();
        assert_eq!(count, 2);
        assert_eq!(db.ordered_image_ids(user_id).unwrap().len(), ids.len());
        let order2 = db.ordered_image_ids(user2.id).unwrap();
        assert_eq!(order2.len(), 2);
        assert!(order2.contains(&ids[1]));
        assert!(order2.contains(&ids[3]));
    }

    #[test]
    fn update_user_settings_updates_fit_and_order() {
        let (db, user_id, ids) = setup_db();
        let order = update_user_settings(&db, user_id, "cover", &["l1".to_string()]).unwrap();
        assert_eq!(order.len(), 2);
        assert!(order.contains(&ids[1]));
        assert!(order.contains(&ids[3]));
        let user = db.get_user(user_id).unwrap().unwrap();
        assert_eq!(user.fit_mode, "cover");
        assert_eq!(db.ordered_image_ids(user_id).unwrap(), order);
    }

    #[test]
    fn update_user_settings_rejects_invalid_input() {
        let (db, user_id, _) = setup_db();
        assert!(matches!(
            update_user_settings(&db, user_id, "stretch", &[]),
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            update_user_settings(&db, 999, "contain", &[]),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn daily_shuffle_decision_rules() {
        let tz = FixedOffset::east_opt(0).unwrap();
        let scheduled = NaiveTime::from_hms_opt(4, 0, 0).unwrap();
        let before = tz.with_ymd_and_hms(2026, 3, 10, 3, 59, 59).unwrap();
        let after = tz.with_ymd_and_hms(2026, 3, 10, 4, 0, 0).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 3, 9)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();
        let today = "2026-03-10";

        assert!(!should_run_daily_shuffle(None, &before, scheduled));
        assert!(should_run_daily_shuffle(None, &after, scheduled));
        assert!(should_run_daily_shuffle(
            Some(&yesterday),
            &after,
            scheduled
        ));
        assert!(!should_run_daily_shuffle(Some(today), &after, scheduled));
        assert!(!should_run_daily_shuffle(
            Some("garbage"),
            &before,
            scheduled
        ));
        assert!(should_run_daily_shuffle(Some("garbage"), &after, scheduled));
    }

    #[test]
    fn maybe_run_daily_shuffle_sets_meta_and_runs_once() {
        let (db, user_id, _) = setup_db();
        let tz = FixedOffset::east_opt(0).unwrap();
        let scheduled = NaiveTime::from_hms_opt(4, 0, 0).unwrap();

        let early = tz.with_ymd_and_hms(2026, 3, 10, 3, 0, 0).unwrap();
        assert!(!maybe_run_daily_shuffle(&db, scheduled, &early).unwrap());
        assert!(db.get_meta(LAST_SHUFFLE_META_KEY).unwrap().is_none());

        let late = tz.with_ymd_and_hms(2026, 3, 10, 4, 0, 0).unwrap();
        assert!(maybe_run_daily_shuffle(&db, scheduled, &late).unwrap());
        assert_eq!(
            db.get_meta(LAST_SHUFFLE_META_KEY).unwrap().as_deref(),
            Some("2026-03-10")
        );
        assert_eq!(db.ordered_image_ids(user_id).unwrap().len(), 4);

        let later = tz.with_ymd_and_hms(2026, 3, 10, 23, 0, 0).unwrap();
        assert!(!maybe_run_daily_shuffle(&db, scheduled, &later).unwrap());

        let next_day = tz.with_ymd_and_hms(2026, 3, 11, 4, 0, 0).unwrap();
        assert!(maybe_run_daily_shuffle(&db, scheduled, &next_day).unwrap());
        assert_eq!(
            db.get_meta(LAST_SHUFFLE_META_KEY).unwrap().as_deref(),
            Some("2026-03-11")
        );
    }
}
