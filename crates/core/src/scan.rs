use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use chrono::Utc;
use rusqlite::params;
use walkdir::WalkDir;

use crate::config::Config;
use crate::db::Database;
use crate::order::{disabled_libraries, regenerate_user_order_tx};
use crate::Result;

/// File extensions considered images (compared case-insensitively).
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "avif", "tif", "tiff", "ico",
];

/// Summary of a library synchronization run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Number of newly discovered images.
    pub added: usize,
    /// Number of existing images whose metadata or library changed.
    pub updated: usize,
    /// Number of images removed because their file or library disappeared.
    pub removed: usize,
    /// Total number of images after the scan.
    pub total: usize,
}

#[derive(Debug, Clone)]
struct ScannedFile {
    path: String,
    mtime: i64,
    size: i64,
}

/// Whether `path` has a supported image extension.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            let ext = ext.to_ascii_lowercase();
            IMAGE_EXTENSIONS.iter().any(|allowed| *allowed == ext)
        })
        .unwrap_or(false)
}

fn scan_folder_files(path: &Path, recursive: bool) -> Vec<ScannedFile> {
    if !path.is_dir() {
        tracing::warn!(path = %path.display(), "library folder does not exist or is not a directory");
        return Vec::new();
    }
    let mut walker = WalkDir::new(path).follow_links(false);
    if !recursive {
        walker = walker.max_depth(1);
    }
    let mut files = Vec::new();
    for entry in walker.into_iter().filter_map(|e| match e {
        Ok(entry) => Some(entry),
        Err(err) => {
            tracing::warn!(error = %err, "error while scanning library folder");
            None
        }
    }) {
        if !entry.file_type().is_file() || !is_image_path(entry.path()) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let size = metadata.len() as i64;
        files.push(ScannedFile {
            path: entry.path().to_string_lossy().into_owned(),
            mtime,
            size,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// Scan one folder and return sorted full paths of supported image files.
///
/// Missing folders yield an empty list.
pub fn scan_folder(path: &Path, recursive: bool) -> Vec<String> {
    scan_folder_files(path, recursive)
        .into_iter()
        .map(|f| f.path)
        .collect()
}

fn scan_libraries_files(config: &Config) -> BTreeMap<String, Vec<ScannedFile>> {
    let mut result: BTreeMap<String, Vec<ScannedFile>> = BTreeMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    for library in &config.libraries {
        let entry = result.entry(library.name.clone()).or_default();
        for folder in &library.paths {
            for file in scan_folder_files(Path::new(&folder.path), folder.recursive) {
                // If a file is reachable through several configured paths it
                // belongs to the first library that claims it.
                if seen.insert(file.path.clone()) {
                    entry.push(file);
                }
            }
        }
        entry.sort_by(|a, b| a.path.cmp(&b.path));
    }
    result
}

/// Scan every configured library folder and return a map of library name to
/// sorted full image paths. Files reachable from multiple paths are assigned
/// to the first library in configuration order.
pub fn scan_libraries(config: &Config) -> BTreeMap<String, Vec<String>> {
    scan_libraries_files(config)
        .into_iter()
        .map(|(library, files)| (library, files.into_iter().map(|f| f.path).collect()))
        .collect()
}

#[derive(Debug)]
struct DesiredImage {
    library: String,
    mtime: i64,
    size: i64,
}

#[derive(Debug)]
struct ExistingImage {
    id: i64,
    library: String,
    mtime: i64,
    size: i64,
}

struct NewImage {
    id: i64,
    library: String,
}

/// Synchronize the database with the configured library folders.
///
/// New images are inserted and appended to the end of each user's existing
/// order. Removed images are deleted (which removes them from orders without
/// changing the relative order of remaining images). A user with no order
/// yet receives a freshly shuffled order. A missing administrator account
/// does not prevent scanning.
pub fn sync_scan(db: &Database, config: &Config) -> Result<ScanReport> {
    let scanned = scan_libraries_files(config);
    let mut desired: BTreeMap<String, DesiredImage> = BTreeMap::new();
    for (library, files) in &scanned {
        for file in files {
            desired.insert(
                file.path.clone(),
                DesiredImage {
                    library: library.clone(),
                    mtime: file.mtime,
                    size: file.size,
                },
            );
        }
    }

    let mut report = ScanReport::default();
    let mut conn = db.lock();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    let existing: HashMap<String, ExistingImage> = {
        let mut stmt = tx.prepare("SELECT id, path, library, mtime, size FROM images")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                ExistingImage {
                    id: row.get(0)?,
                    library: row.get(2)?,
                    mtime: row.get(3)?,
                    size: row.get(4)?,
                },
            ))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (path, image) = row?;
            map.insert(path, image);
        }
        map
    };

    let now = Utc::now().timestamp();
    let mut new_images: Vec<NewImage> = Vec::new();

    {
        let mut insert_stmt = tx.prepare(
            "INSERT INTO images (path, library, mtime, size, added_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut update_stmt =
            tx.prepare("UPDATE images SET library = ?1, mtime = ?2, size = ?3 WHERE id = ?4")?;
        for (path, wanted) in &desired {
            match existing.get(path) {
                Some(current) => {
                    if current.library != wanted.library
                        || current.mtime != wanted.mtime
                        || current.size != wanted.size
                    {
                        update_stmt.execute(params![
                            wanted.library,
                            wanted.mtime,
                            wanted.size,
                            current.id
                        ])?;
                        report.updated += 1;
                    }
                }
                None => {
                    insert_stmt.execute(params![
                        path,
                        wanted.library,
                        wanted.mtime,
                        wanted.size,
                        now
                    ])?;
                    let id = tx.last_insert_rowid();
                    new_images.push(NewImage {
                        id,
                        library: wanted.library.clone(),
                    });
                    report.added += 1;
                }
            }
        }
    }

    // Remove images whose files or libraries no longer exist. Foreign key
    // cascades remove them from user_order as well.
    for (path, current) in &existing {
        if !desired.contains_key(path) {
            tx.execute("DELETE FROM images WHERE id = ?1", params![current.id])?;
            report.removed += 1;
        }
    }

    // New images are ordered by path because `desired` is a BTreeMap.
    new_images.sort_by_key(|image| image.id);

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
    for user_id in user_ids {
        let disabled = disabled_libraries(&tx, user_id)?;
        let order_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM user_order WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )?;
        if order_count == 0 {
            // First population (or everything was removed): create a fresh
            // randomized order.
            regenerate_user_order_tx(&tx, user_id, &mut rng)?;
            continue;
        }
        let max_position: Option<i64> = tx.query_row(
            "SELECT MAX(position) FROM user_order WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )?;
        let mut next_position = max_position.map(|p| p + 1).unwrap_or(0);
        let mut insert_order = tx.prepare(
            "INSERT OR IGNORE INTO user_order (user_id, image_id, position) VALUES (?1, ?2, ?3)",
        )?;
        for image in &new_images {
            if disabled.contains(&image.library) {
                continue;
            }
            let changed = insert_order.execute(params![user_id, image.id, next_position])?;
            if changed > 0 {
                next_position += 1;
            }
        }
    }

    report.total = desired.len();
    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, FolderConfig, LibraryConfig};
    use std::fs;

    fn touch(dir: &Path, relative: &str) {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"fake image data").unwrap();
    }

    fn test_config(root: &Path, recursive: bool) -> Config {
        Config {
            listen: "127.0.0.1:8080".to_string(),
            database_path: "/tmp/unused.db".to_string(),
            libraries: vec![LibraryConfig {
                name: "main".to_string(),
                paths: vec![FolderConfig {
                    path: root.to_string_lossy().into_owned(),
                    recursive,
                }],
            }],
            daily_shuffle_time: "04:00".to_string(),
            rescan_interval_seconds: 3600,
            debounce_milliseconds: 500,
        }
    }

    #[test]
    fn recognizes_image_extensions() {
        assert!(is_image_path(Path::new("/a/b.JPG")));
        assert!(is_image_path(Path::new("photo.jpeg")));
        assert!(is_image_path(Path::new("x.png")));
        assert!(is_image_path(Path::new("x.webp")));
        assert!(is_image_path(Path::new("x.Avif")));
        assert!(!is_image_path(Path::new("notes.txt")));
        assert!(!is_image_path(Path::new("noext")));
        assert!(!is_image_path(Path::new("")));
    }

    #[test]
    fn scan_folder_non_recursive_vs_recursive() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "one.png");
        touch(dir.path(), "two.JPG");
        touch(dir.path(), "notes.txt");
        touch(dir.path(), "sub/three.gif");
        touch(dir.path(), "sub/deeper/four.jpg");

        let flat = scan_folder(dir.path(), false);
        assert_eq!(flat.len(), 2);
        assert!(flat[0].ends_with("one.png"));
        assert!(flat[1].ends_with("two.JPG"));

        let deep = scan_folder(dir.path(), true);
        assert_eq!(deep.len(), 4);
        assert!(deep.iter().any(|p| p.ends_with("four.jpg")));
        let mut sorted_paths = deep.clone();
        sorted_paths.sort();
        assert_eq!(deep, sorted_paths);
    }

    #[test]
    fn scan_folder_missing_returns_empty() {
        assert!(scan_folder(Path::new("/does/not/exist/anywhere"), true).is_empty());
    }

    #[test]
    fn scan_libraries_assigns_files_to_first_library() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.jpg");
        touch(dir.path(), "sub/b.png");
        let root = dir.path().to_string_lossy().into_owned();
        let config = Config {
            listen: "127.0.0.1:8080".to_string(),
            database_path: "/tmp/unused.db".to_string(),
            libraries: vec![
                LibraryConfig {
                    name: "first".to_string(),
                    paths: vec![FolderConfig {
                        path: root.clone(),
                        recursive: true,
                    }],
                },
                LibraryConfig {
                    name: "second".to_string(),
                    paths: vec![FolderConfig {
                        path: root,
                        recursive: true,
                    }],
                },
            ],
            daily_shuffle_time: "04:00".to_string(),
            rescan_interval_seconds: 3600,
            debounce_milliseconds: 500,
        };
        let scanned = scan_libraries(&config);
        assert_eq!(scanned["first"].len(), 2);
        assert!(scanned["second"].is_empty());
    }

    #[test]
    fn sync_scan_initial_population_and_order_stability() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.jpg");
        touch(dir.path(), "b.jpg");
        let config = test_config(dir.path(), true);
        let db = Database::open_in_memory().unwrap();
        let user = db.create_user("alice", "h", false).unwrap();

        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(report.added, 2);
        assert_eq!(report.total, 2);
        let first_order = db.ordered_image_ids(user.id).unwrap();
        assert_eq!(first_order.len(), 2);

        // A no-op rescan changes nothing.
        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(
            report,
            ScanReport {
                added: 0,
                updated: 0,
                removed: 0,
                total: 2
            }
        );
        assert_eq!(db.ordered_image_ids(user.id).unwrap(), first_order);

        // A new image is appended to the end without disturbing the prefix.
        touch(dir.path(), "c.png");
        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(report.added, 1);
        let second_order = db.ordered_image_ids(user.id).unwrap();
        assert_eq!(second_order.len(), 3);
        assert_eq!(&second_order[..2], &first_order[..]);
        let new_id = second_order[2];
        assert!(db
            .get_image(new_id)
            .unwrap()
            .unwrap()
            .path
            .ends_with("c.png"));

        // Deleting an image removes it but leaves the relative order intact.
        let removed_id = second_order[0];
        let removed_path = db.get_image(removed_id).unwrap().unwrap().path;
        fs::remove_file(&removed_path).unwrap();
        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.total, 2);
        assert_eq!(
            db.ordered_image_ids(user.id).unwrap(),
            second_order[1..].to_vec()
        );
        assert!(db.get_image(removed_id).unwrap().is_none());
    }

    #[test]
    fn sync_scan_respects_disabled_libraries_and_detects_modifications() {
        let dir = tempfile::tempdir().unwrap();
        let lib_a = dir.path().join("a");
        let lib_b = dir.path().join("b");
        fs::create_dir_all(&lib_a).unwrap();
        fs::create_dir_all(&lib_b).unwrap();
        touch(&lib_a, "one.jpg");
        touch(&lib_b, "two.jpg");
        let config = Config {
            listen: "127.0.0.1:8080".to_string(),
            database_path: "/tmp/unused.db".to_string(),
            libraries: vec![
                LibraryConfig {
                    name: "A".to_string(),
                    paths: vec![FolderConfig {
                        path: lib_a.to_string_lossy().into_owned(),
                        recursive: false,
                    }],
                },
                LibraryConfig {
                    name: "B".to_string(),
                    paths: vec![FolderConfig {
                        path: lib_b.to_string_lossy().into_owned(),
                        recursive: false,
                    }],
                },
            ],
            daily_shuffle_time: "04:00".to_string(),
            rescan_interval_seconds: 3600,
            debounce_milliseconds: 500,
        };
        let db = Database::open_in_memory().unwrap();
        let user = db.create_user("alice", "h", false).unwrap();
        {
            let conn = db.lock();
            conn.execute(
                "INSERT INTO user_disabled_libraries (user_id, library) VALUES (?1, 'B')",
                params![user.id],
            )
            .unwrap();
        }
        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(report.added, 2);
        let order = db.ordered_image_ids(user.id).unwrap();
        assert_eq!(order.len(), 1);
        assert!(db
            .get_image(order[0])
            .unwrap()
            .unwrap()
            .path
            .ends_with("one.jpg"));

        // Adding an image to a disabled library does not touch the order.
        touch(&lib_b, "three.jpg");
        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(report.added, 1);
        assert_eq!(db.ordered_image_ids(user.id).unwrap(), order);

        // Modifying a file updates its metadata.
        fs::write(
            lib_a.join("one.jpg"),
            b"a much longer image payload for the update test",
        )
        .unwrap();
        let report = sync_scan(&db, &config).unwrap();
        assert_eq!(report.updated, 1);
        assert_eq!(report.total, 3);
    }

    #[test]
    fn sync_scan_handles_removed_library_and_empty_users() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.jpg");
        let config = test_config(dir.path(), false);
        let db = Database::open_in_memory().unwrap();
        let user = db.create_user("alice", "h", false).unwrap();
        sync_scan(&db, &config).unwrap();
        assert_eq!(db.ordered_image_ids(user.id).unwrap().len(), 1);

        // Configure a library that has no images.
        let mut config2 = config.clone();
        config2.libraries[0].paths[0].path = "/nonexistent/library/path".to_string();
        let report = sync_scan(&db, &config2).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.total, 0);
        assert!(db.ordered_image_ids(user.id).unwrap().is_empty());

        // Empty database with no users scans fine.
        let db2 = Database::open_in_memory().unwrap();
        assert_eq!(sync_scan(&db2, &config).unwrap().added, 1);
    }
}
