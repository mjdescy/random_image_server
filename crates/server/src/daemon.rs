use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use chrono::Local;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use random_image_core::config::Config;
use random_image_core::order::maybe_run_daily_shuffle;
use random_image_core::scan::sync_scan;
use random_image_core::{Error as CoreError, Result};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

use crate::state::AppState;

fn io_error(message: String) -> CoreError {
    CoreError::Io(std::io::Error::other(message))
}

/// Synchronize all configured libraries with the database and run the daily
/// order regeneration if it is due. This is safe to call from a periodic
/// systemd timer (`random-image-server scan`) or from the in-process daemon.
pub async fn sync_libraries(state: &AppState) -> Result<()> {
    let state = state.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let report = sync_scan(&state.db, &state.config)?;
        tracing::info!(
            added = report.added,
            updated = report.updated,
            removed = report.removed,
            total = report.total,
            "library scan complete"
        );
        let scheduled = state.config.daily_time()?;
        if maybe_run_daily_shuffle(&state.db, scheduled, &Local::now())? {
            tracing::info!("daily image order regeneration completed");
        }
        Ok(())
    })
    .await
    .map_err(|err| io_error(format!("library sync task failed: {err}")))??;
    Ok(())
}

fn ensure_watches(
    watcher: &mut RecommendedWatcher,
    config: &Config,
    watched: &mut HashMap<PathBuf, RecursiveMode>,
) {
    for library in &config.libraries {
        for folder in &library.paths {
            let path = PathBuf::from(&folder.path);
            let desired = if folder.recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            if let Some(existing) = watched.get(&path) {
                if *existing == desired || *existing == RecursiveMode::Recursive {
                    continue;
                }
                // Upgrade a non-recursive watch to recursive.
                let _ = watcher.unwatch(&path);
                watched.remove(&path);
            }
            match watcher.watch(&path, desired) {
                Ok(()) => {
                    tracing::info!(
                        path = %path.display(),
                        recursive = folder.recursive,
                        "watching library folder for changes"
                    );
                    watched.insert(path, desired);
                }
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "cannot watch library folder; fallback scanning will still pick it up"
                    );
                }
            }
        }
    }
}

/// Run the scanner daemon until `shutdown` becomes `true` (or is dropped).
///
/// The daemon uses inotify (through `notify`) to react to filesystem changes
/// with a short debounce, a periodic fallback full rescan, and a periodic
/// check for the configured daily order regeneration time.
pub async fn run_daemon(state: AppState, mut shutdown: watch::Receiver<bool>) -> Result<()> {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut watcher =
        notify::recommended_watcher(move |result: notify::Result<notify::Event>| match result {
            Ok(event) => {
                tracing::trace!(?event, "filesystem event");
                let _ = event_tx.send(());
            }
            Err(err) => tracing::warn!(error = %err, "filesystem watcher error"),
        })
        .map_err(|err| io_error(format!("cannot create filesystem watcher: {err}")))?;

    let mut watched: HashMap<PathBuf, RecursiveMode> = HashMap::new();
    ensure_watches(&mut watcher, &state.config, &mut watched);

    // Initial synchronization so a standalone daemon is immediately correct.
    sync_libraries(&state).await?;

    let debounce = Duration::from_millis(state.config.debounce_milliseconds.max(1));
    let rescan_period = Duration::from_secs(state.config.rescan_interval_seconds.max(1));
    let mut rescan_tick = tokio::time::interval_at(Instant::now() + rescan_period, rescan_period);
    rescan_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let shuffle_check_period = Duration::from_secs(30);
    let mut shuffle_tick =
        tokio::time::interval_at(Instant::now() + shuffle_check_period, shuffle_check_period);
    shuffle_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                let stop = changed.is_err() || *shutdown.borrow();
                if stop {
                    break;
                }
            }
            event = event_rx.recv() => {
                if event.is_none() {
                    break;
                }
                tokio::time::sleep(debounce).await;
                while event_rx.try_recv().is_ok() {}
                if let Err(err) = sync_libraries(&state).await {
                    tracing::error!(error = %err, "scan after filesystem event failed");
                }
            }
            _ = rescan_tick.tick() => {
                ensure_watches(&mut watcher, &state.config, &mut watched);
                if let Err(err) = sync_libraries(&state).await {
                    tracing::error!(error = %err, "fallback library scan failed");
                }
            }
            _ = shuffle_tick.tick() => {
                let shuffle_state = state.clone();
                let result = tokio::task::spawn_blocking(move || -> Result<bool> {
                    let scheduled = shuffle_state.config.daily_time()?;
                    maybe_run_daily_shuffle(&shuffle_state.db, scheduled, &Local::now())
                })
                .await;
                match result {
                    Ok(Ok(true)) => tracing::info!("daily image order regeneration completed"),
                    Ok(Ok(false)) => {}
                    Ok(Err(err)) => tracing::error!(error = %err, "daily order regeneration failed"),
                    Err(err) => tracing::error!(error = %err, "daily order regeneration task failed"),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use random_image_core::config::{FolderConfig, LibraryConfig};
    use random_image_core::db::Database;
    use std::time::Duration as StdDuration;

    fn setup() -> (AppState, tempfile::TempDir, std::path::PathBuf, i64) {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir_all(&images).unwrap();
        let config = Config {
            listen: "127.0.0.1:0".to_string(),
            database_path: dir.path().join("test.db").to_string_lossy().into_owned(),
            libraries: vec![LibraryConfig {
                name: "main".to_string(),
                paths: vec![FolderConfig {
                    path: images.to_string_lossy().into_owned(),
                    recursive: true,
                }],
            }],
            daily_shuffle_time: "04:00".to_string(),
            rescan_interval_seconds: 3600,
            debounce_milliseconds: 50,
        };
        let db = Database::open_in_memory().unwrap();
        let user = db.create_user("alice", "h", false).unwrap();
        let state = AppState::new(config, db);
        (state, dir, images, user.id)
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
        for _ in 0..100 {
            if condition() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sync_libraries_populates_database() {
        let (state, _dir, images, user_id) = setup();
        std::fs::write(images.join("a.jpg"), b"one").unwrap();
        sync_libraries(&state).await.unwrap();
        assert_eq!(state.db.ordered_image_ids(user_id).unwrap().len(), 1);

        std::fs::write(images.join("b.png"), b"two").unwrap();
        sync_libraries(&state).await.unwrap();
        assert_eq!(state.db.ordered_image_ids(user_id).unwrap().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_daemon_reacts_to_new_files_and_shuts_down() {
        let (state, _dir, images, user_id) = setup();
        std::fs::write(images.join("first.jpg"), b"one").unwrap();
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(run_daemon(state.clone(), rx));

        assert!(
            wait_until(|| state.db.ordered_image_ids(user_id).unwrap().len() == 1).await,
            "initial scan did not populate the order"
        );

        std::fs::write(images.join("second.jpg"), b"two").unwrap();
        assert!(
            wait_until(|| state.db.ordered_image_ids(user_id).unwrap().len() == 2).await,
            "inotify event did not trigger a rescan"
        );

        tx.send(true).unwrap();
        let result = tokio::time::timeout(StdDuration::from_secs(5), handle)
            .await
            .expect("daemon did not stop")
            .expect("daemon task panicked");
        assert!(result.is_ok());
    }
}
