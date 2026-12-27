//! Browser storage: the database image + the uploaded course files,
//! persisted in `localStorage` across visits.
//!
//! The database lives in SQLite's **in-memory VFS** (rusqlite's wasm path
//! — `sqlite-wasm-rs` installs `rsqlite-vfs`'s memvfs at SQLite init), so
//! nothing reaches a disk by itself. This layer bridges the gap:
//!
//! - [`WebStorage::materialize`] runs *before* the app opens its database:
//!   the saved image is imported into the VFS under the same file name
//!   `storage::open` will use (a first connection would otherwise create
//!   an empty file and lock the image out), and the stored course files
//!   are written back into `courses_dir`.
//! - [`WebStorage::persist`] runs on a timer (2 s) and on `pagehide`:
//!   the live database is checkpointed through the app's own connection
//!   (WAL pages merge into the main file), exported via `rsqlite-vfs`'s
//!   transfer API, and stored base64-encoded. Course files are stored
//!   verbatim under `course::<file-name>` keys; removed files drop their
//!   keys. The app's theme preference is mirrored into a plain key
//!   ([`THEME_KEY`]) so the pre-wasm entry dialog (index.html) can paint
//!   itself with it.
//!
//! Everything here is synchronous (`localStorage` + the VFS transfer), so
//! the `pagehide` flush needs no async plumbing. A SHA-256 per stored item
//! skips unchanged content — the timer's common pass costs nothing.
//!
//! `localStorage`'s ~5 MB quota is ample for an FSRS database + course
//! TOML files; if that ever changes, the storage backend is the seam to
//! replace (keys and hashes stay).

use std::collections::HashMap;
use std::path::PathBuf;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use web_sys::Storage;

use learn_gui::app::LearnApp;
use rsqlite_vfs::{VfsFilesManager as _, memvfs::MemVfsUtil, transfer::DbTransfer as _};

/// The base64-encoded database image.
const DB_KEY: &str = "learn_app.db.v1";
/// `learn_app.course.<file-name>.v1` → the file's TOML text.
const COURSE_PREFIX: &str = "learn_app.course.";
const COURSE_SUFFIX: &str = ".v1";
/// The app's theme preference, mirrored out of the database for the
/// **entry dialog** (index.html): the dialog paints itself before any
/// Rust runs, and a plain key is what its CSS can read — the database
/// image is base64 SQLite, which the page cannot parse. [`persist_theme`]
/// keeps the key in step with the `prefs` table; the page resolves
/// `"system"` against the OS, like the app's own resolver.
const THEME_KEY: &str = "learn_app.theme.v1";

#[derive(Clone)]
pub struct WebStorage {
    db_path: PathBuf,
    courses_dir: PathBuf,
    /// SHA-256 of the last persisted content, per storage key — unchanged
    /// items are skipped on the next pass.
    hashes: HashMap<String, String>,
}

impl WebStorage {
    pub fn new(db_path: PathBuf, courses_dir: PathBuf) -> Self {
        Self {
            db_path,
            courses_dir,
            hashes: HashMap::new(),
        }
    }

    /// The database's VFS file name: the path string `storage::open`
    /// hands SQLite — import and export must use the same name.
    fn db_name(&self) -> String {
        self.db_path.to_string_lossy().into_owned()
    }

    /// Restore the saved state into the emulated FS. Call **before** the
    /// app opens its database (see the module docs).
    pub fn materialize(&mut self) {
        self.materialize_db();
        self.materialize_courses();
    }

    /// Import the saved database image into the VFS (no-op when there is
    /// none or the image is unreadable).
    fn materialize_db(&self) {
        let Some(saved) = local_storage().and_then(|s| s.get_item(DB_KEY).ok().flatten()) else {
            return; // first visit — nothing stored yet
        };
        let Ok(bytes) = BASE64_STANDARD.decode(&saved) else {
            eprintln!("materialize_db: stored image is not base64");
            return;
        };
        // Opening any connection initialises SQLite — which installs the
        // in-memory VFS (`sqlite3_os_init` ⇒ memvfs). The probe is only
        // there to trigger that; the image then lands under the app's
        // file name, ready for `storage::open`.
        let Ok(probe) = rusqlite::Connection::open_in_memory() else {
            eprintln!("materialize_db: probe connection failed");
            return;
        };
        let Ok(util) = (unsafe { MemVfsUtil::get() }) else {
            eprintln!("materialize_db: memvfs not installed");
            return;
        };
        let name = self.db_name();
        let _ = util.remove(&name); // a stale empty file must not block the import
        if let Err(e) = util.import_db(&name, &bytes) {
            eprintln!("materialize_db: import_db({name}): {e}");
        }
        drop(probe);
    }

    /// Write every stored course file back into `courses_dir`.
    fn materialize_courses(&mut self) {
        let Some(storage) = local_storage() else {
            return;
        };
        if let Err(e) = learn_core::fs::create_dir_all(&self.courses_dir) {
            eprintln!("materialize_courses: create_dir_all: {e}");
        }
        for key in keys_with_prefix(&storage, COURSE_PREFIX) {
            let Some(name) = key
                .strip_prefix(COURSE_PREFIX)
                .and_then(|k| k.strip_suffix(COURSE_SUFFIX))
            else {
                continue;
            };
            let Some(text) = storage.get_item(&key).ok().flatten() else {
                continue;
            };
            let dest = self.courses_dir.join(name);
            if let Err(e) = learn_core::fs::write(&dest, text.as_bytes()) {
                eprintln!("materialize_courses: write {}: {e}", dest.display());
            }
            self.hashes.insert(key, sha256_hex(text.as_bytes()));
        }
    }

    /// Persist the current state (timer tick + `pagehide`). Unchanged
    /// content is skipped via the hash map.
    pub fn persist(&mut self, app: &mut LearnApp) {
        self.persist_db(app);
        self.persist_courses();
        self.persist_theme(app);
    }

    /// Checkpoint + export the live database image into storage.
    fn persist_db(&mut self, app: &mut LearnApp) {
        // Checkpoint through the app's connection so the exported image
        // is current (WAL pages merge into the main file). Best-effort:
        // a VFS without WAL support simply keeps the file current.
        if let Err(e) = app.with_conn(|conn| {
            Ok::<_, anyhow::Error>(conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?)
        }) {
            eprintln!("persist_db: checkpoint/open: {e:#}");
        }
        let Ok(util) = (unsafe { MemVfsUtil::get() }) else {
            eprintln!("persist_db: memvfs not installed");
            return;
        };
        // The file exists once the app has opened (or created) it.
        let Ok(bytes) = util.export_db(&self.db_name()) else {
            eprintln!("persist_db: export_db({}) failed", self.db_name());
            return;
        };
        let hash = sha256_hex(&bytes);
        if self.hashes.get(DB_KEY).is_some_and(|h| h == &hash) {
            return; // unchanged since the last pass
        }
        if let Some(storage) = local_storage() {
            let _ = storage.set_item(DB_KEY, &BASE64_STANDARD.encode(&bytes));
            self.hashes.insert(DB_KEY.into(), hash);
        }
    }

    /// Mirror `courses_dir` into the `course::<name>` keys — new and
    /// changed files are stored, removed files drop theirs.
    fn persist_courses(&mut self) {
        let Ok(entries) = learn_core::fs::read_dir(&self.courses_dir) else {
            eprintln!(
                "persist_courses: read_dir({}) failed",
                self.courses_dir.display()
            );
            return;
        };
        let mut live: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(bytes) = learn_core::fs::read(&path) else {
                continue;
            };
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let key = format!("{COURSE_PREFIX}{name}{COURSE_SUFFIX}");
            let hash = sha256_hex(&bytes);
            let changed = self.hashes.get(&key).is_none_or(|h| h != &hash);
            live.push(key.clone());
            if changed {
                if let Some(storage) = local_storage() {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let _ = storage.set_item(&key, &text);
                }
                self.hashes.insert(key, hash);
            }
        }
        // Files gone from the directory: drop their keys.
        let stale: Vec<String> = self
            .hashes
            .keys()
            .filter(|k| k.starts_with(COURSE_PREFIX))
            .filter(|k| !live.contains(k))
            .cloned()
            .collect();
        for key in stale {
            if let Some(storage) = local_storage() {
                let _ = storage.remove_item(&key);
            }
            self.hashes.remove(&key);
        }
    }

    /// Mirror the app's theme preference into [`THEME_KEY`] so the entry
    /// dialog (index.html, pre-wasm) can paint itself with the theme the
    /// user last picked. Unchanged values are skipped through the same
    /// hash map as the other items.
    fn persist_theme(&mut self, app: &mut LearnApp) {
        let pref = app.theme_pref();
        let hash = sha256_hex(pref.as_bytes());
        if self.hashes.get(THEME_KEY).is_some_and(|h| h == &hash) {
            return; // unchanged since the last pass
        }
        if let Some(storage) = local_storage() {
            let _ = storage.set_item(THEME_KEY, pref);
            self.hashes.insert(THEME_KEY.into(), hash);
        }
    }

    /// Remove every stored key — the "Reset web data" button. (The hash
    /// map goes stale, but the button reloads the page right after.)
    pub fn clear(&self) {
        let Some(storage) = local_storage() else {
            return;
        };
        for key in all_keys(&storage) {
            let _ = storage.remove_item(&key);
        }
    }

    /// The `?selftest=1` browser check: a full storage round-trip in a
    /// real engine (no canvas needed) — persist, clear, materialize, and
    /// re-open the database. The headless render check reads the verdict
    /// off a screenshot; `Ok` describes what ran.
    pub fn selftest(&mut self, app: &mut LearnApp) -> Result<String, String> {
        // 0. What does this platform's std::fs support? (The emulated FS
        //    is the whole storage story on wasm — report per operation.)
        let probe = learn_core::fs::create_dir_all(self.courses_dir.join("probe"))
            .map(|_| "create_dir_all=ok".to_owned())
            .unwrap_or_else(|e| format!("create_dir_all={e}"));
        let probe_file = self.courses_dir.join("probe/p.txt");
        let write = learn_core::fs::write(&probe_file, b"x")
            .map(|_| "write=ok".to_owned())
            .unwrap_or_else(|e| format!("write={e}"));
        let read_dir = learn_core::fs::read_dir(&self.courses_dir.join("probe"))
            .map(|_| "read_dir=ok".to_owned())
            .unwrap_or_else(|e| format!("read_dir={e}"));
        let copy = learn_core::fs::copy(&probe_file, self.courses_dir.join("probe/p2.txt"))
            .map(|_| "copy=ok".to_owned())
            .unwrap_or_else(|e| format!("copy={e}"));
        let remove = learn_core::fs::remove_file(&probe_file)
            .map(|_| "remove_file=ok".to_owned())
            .unwrap_or_else(|e| format!("remove_file={e}"));
        let canonicalize = learn_core::fs::canonicalize(&probe_file)
            .map(|_| "canonicalize=ok".to_owned())
            .unwrap_or_else(|e| format!("canonicalize={e}"));
        let probe_line = format!("[{probe} {write} {read_dir} {copy} {remove} {canonicalize}]");

        let verdict = self.selftest_inner(app);
        match verdict {
            Ok(v) => Ok(format!("{v} {probe_line}")),
            Err(e) => Err(format!("{e} {probe_line}")),
        }
    }

    fn selftest_inner(&mut self, app: &mut LearnApp) -> Result<String, String> {
        // 0. The user's stored state — step 4 restores it after the
        //    round-trip's own clear (see `snapshot_storage`).
        let saved = snapshot_storage();
        // 1. A course file + the live database persist into storage.
        let course = self.courses_dir.join("selftest.toml");
        learn_core::fs::create_dir_all(&self.courses_dir)
            .map_err(|e| format!("create_dir_all: {e}"))?;
        learn_core::fs::write(&course, "[meta]\nid = \"selftest\"\n")
            .map_err(|e| format!("write course: {e}"))?;
        self.persist(app);
        let storage = local_storage().ok_or("no localStorage")?;
        if storage.get_item(DB_KEY).ok().flatten().is_none() {
            return Err("database image missing after persist".into());
        }
        let course_key = format!("{COURSE_PREFIX}selftest.toml{COURSE_SUFFIX}");
        if storage.get_item(&course_key).ok().flatten().is_none() {
            return Err("course key missing after persist".into());
        }
        // The entry dialog's theme mirror: the persisted pref must land in
        // the plain key the page reads before any Rust runs.
        if storage.get_item(THEME_KEY).ok().flatten().is_none() {
            return Err("theme key missing after persist".into());
        }

        // 2. Wipe the emulated FS copy and materialize it back from the
        //    stored state (a fresh handle: no in-memory hashes to lean on).
        let _ = learn_core::fs::remove_file(&course);
        let mut fresh = WebStorage::new(self.db_path.clone(), self.courses_dir.clone());
        fresh.materialize();
        if !learn_core::fs::exists(&course) {
            return Err("course file not restored by materialize".into());
        }
        let util = unsafe { MemVfsUtil::get() }.map_err(|e| e.to_string())?;
        if !util.contains(&self.db_name()).unwrap_or(false) {
            return Err("database image not restored by materialize".into());
        }

        // 3. The restored database opens and queries.
        let conn = rusqlite::Connection::open(&self.db_path).map_err(|e| e.to_string())?;
        conn.query_row("SELECT count(*) FROM srs_state", [], |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())?;

        // 4. Clean up after the test. The round-trip's artefacts go, and
        //    the user's stored state comes back key for key: `clear()`
        //    here would silently wipe a real browser's data (the check is
        //    a documented URL away from the app, not a throwaway profile).
        let _ = learn_core::fs::remove_file(&course);
        let _ = learn_core::fs::remove_dir_all(self.courses_dir.join("probe"));
        restore_storage(saved);
        Ok("selftest: ok".to_owned())
    }
}

/// Every stored key with its value — the selftest's save/restore pair:
/// the round-trip clears storage to exercise the wipe path, and a real
/// browser must hold its data afterwards.
fn snapshot_storage() -> Vec<(String, String)> {
    let Some(storage) = local_storage() else {
        return Vec::new();
    };
    all_keys(&storage)
        .into_iter()
        .filter_map(|k| storage.get_item(&k).ok().flatten().map(|v| (k, v)))
        .collect()
}

/// Drop every key, then write the snapshot back.
fn restore_storage(saved: Vec<(String, String)>) {
    let Some(storage) = local_storage() else {
        return;
    };
    for key in all_keys(&storage) {
        let _ = storage.remove_item(&key);
    }
    for (key, value) in saved {
        let _ = storage.set_item(&key, &value);
    }
}

fn local_storage() -> Option<Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// Every storage key with the given prefix.
fn keys_with_prefix(storage: &Storage, prefix: &str) -> Vec<String> {
    all_keys(storage)
        .into_iter()
        .filter(|k| k.starts_with(prefix))
        .collect()
}

/// All storage keys (localStorage exposes them by index).
fn all_keys(storage: &Storage) -> Vec<String> {
    let Ok(len) = storage.length() else {
        return Vec::new();
    };
    (0..len)
        .filter_map(|i| storage.key(i).ok().flatten())
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
