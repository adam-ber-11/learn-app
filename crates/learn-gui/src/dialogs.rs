//! File dialogs — one API on both platforms.
//!
//! Native keeps the blocking [`rfd::FileDialog`] (the frame blocks while
//! the OS dialog is open, exactly as before). Browsers have no blocking
//! dialog, so the wasm path runs [`rfd::AsyncFileDialog`] on the JS event
//! loop ([`wasm_bindgen_futures::spawn_local`]) and delivers the result
//! through a channel; [`LearnApp::ui`](super::app) drains those with
//! [`drain`].
//!
//! Picked *files* on wasm are browser blobs with no path — they are
//! materialized into a scratch directory so the whole add / merge /
//! rename flow (and every `loader` call) keeps working on plain paths.
//! Saved files are the mirror image: the export writes to a scratch path
//! and the bytes are handed to rfd's writable handle, which renders the
//! browser's download link.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

#[cfg(target_arch = "wasm32")]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_arch = "wasm32")]
use std::task::{Context, Poll, Waker};

#[cfg(not(target_arch = "wasm32"))]
use rfd::FileDialog;
#[cfg(target_arch = "wasm32")]
use rfd::{AsyncFileDialog, FileHandle};

/// A file-dialog result: resolved now, or delivered through a channel on
/// a later frame (wasm only — native dialogs block and resolve in place).
pub(crate) enum Outcome<T> {
    Ready(T),
    #[cfg_attr(
        not(target_arch = "wasm32"),
        expect(dead_code, reason = "wasm-only variant; native resolves in place")
    )]
    Pending(Receiver<T>),
}

/// Drain a pending receiver held in an app field: `Some(value)` once the
/// dialog resolved, `None` while it is still open. A sender dropped
/// without sending resolves to `None` and clears the slot.
pub(crate) fn drain<T>(slot: &mut Option<Receiver<T>>) -> Option<T> {
    let rx = slot.as_ref()?;
    match rx.try_recv() {
        Ok(value) => {
            slot.take();
            Some(value)
        }
        // Still open — keep the slot.
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            slot.take();
            None
        }
    }
}

/// Where a *save* dialog's bytes should go: the chosen path (native) or
/// a browser handle whose [`FileHandle::write`] renders a download link
/// (wasm).
pub(crate) enum SaveTarget {
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "wasm saves resolve to the Web handle")
    )]
    Path(PathBuf),
    #[cfg(target_arch = "wasm32")]
    Web(FileHandle),
}

impl SaveTarget {
    /// The suggested file name (the dialog seed on native, the download
    /// name on wasm).
    pub(crate) fn file_name(&self) -> String {
        match self {
            Self::Path(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".to_owned()),
            #[cfg(target_arch = "wasm32")]
            Self::Web(h) => h.file_name(),
        }
    }

    /// The native path, when the target is one.
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Path(p) => Some(p),
            #[cfg(target_arch = "wasm32")]
            Self::Web(_) => None,
        }
    }

    /// The wasm handle, when the target is one.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn handle(&self) -> Option<&FileHandle> {
        match self {
            Self::Path(_) => None,
            Self::Web(h) => Some(h),
        }
    }
}

/// Multi-pick course files (the Courses tab's "Add course"). On wasm each
/// blob is read and written into `scratch`, so the result is always paths.
pub(crate) fn pick_files(dir: &Path, scratch: &Path) -> Outcome<Vec<PathBuf>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = scratch; // native picks are real paths — no scratch needed
        let picked = FileDialog::new()
            .add_filter("Course", &["toml"])
            .set_directory(dir)
            .pick_files();
        Outcome::Ready(picked.unwrap_or_default())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let (tx, rx) = std::sync::mpsc::channel();
        // The future outlives the call — own the paths.
        let dir = dir.to_path_buf();
        let scratch = scratch.to_path_buf();
        wasm_bindgen_futures::spawn_local(async move {
            let picked = AsyncFileDialog::new()
                .add_filter("Course", &["toml"])
                .set_directory(dir)
                .pick_files()
                .await;
            let mut paths = Vec::new();
            if let Some(handles) = picked {
                for handle in &handles {
                    if let Some(path) = materialize(handle, &scratch).await {
                        paths.push(path);
                    }
                }
            }
            let _ = tx.send(paths);
        });
        Outcome::Pending(rx)
    }
}

/// Pick one file (the Settings "Import…"). On wasm the blob is read and
/// written into `scratch` keeping the picked file's name, so the import
/// dispatch (`.db` / `.zip` / `.json`) keeps working on the extension.
pub(crate) fn pick_file(dir: Option<&Path>, scratch: &Path) -> Outcome<Option<PathBuf>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = scratch; // native picks are real paths — no scratch needed
        let mut dialog = FileDialog::new().add_filter("Learn exports", &["db", "zip", "json"]);
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
        Outcome::Ready(dialog.pick_file())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut dialog = AsyncFileDialog::new().add_filter("Learn exports", &["db", "zip", "json"]);
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        // The future outlives the call — own the scratch path.
        let scratch = scratch.to_path_buf();
        wasm_bindgen_futures::spawn_local(async move {
            let picked = dialog.pick_file().await;
            let path = match picked {
                Some(handle) => materialize(&handle, &scratch).await,
                None => None,
            };
            let _ = tx.send(path);
        });
        Outcome::Pending(rx)
    }
}

/// A *save* dialog (the Settings exports). Native blocks and returns the
/// chosen path; on wasm rfd's save resolves immediately with a writable
/// handle (the download link appears once the bytes are written to it).
pub(crate) fn save_file(
    dir: Option<&Path>,
    name: &str,
    filter: &str,
    exts: &[&str],
) -> Outcome<Option<SaveTarget>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut dialog = FileDialog::new()
            .set_file_name(name)
            .add_filter(filter, exts);
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
        Outcome::Ready(dialog.save_file().map(SaveTarget::Path))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut dialog = AsyncFileDialog::new()
            .set_file_name(name)
            .add_filter(filter, exts);
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
        // `save_file` on wasm is a ready future — poll it once inline.
        let mut future = Box::pin(dialog.save_file());
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let handle = match future.as_mut().poll(&mut cx) {
            Poll::Ready(handle) => handle,
            Poll::Pending => None, // unreachable: rfd's wasm save is ready
        };
        Outcome::Ready(handle.map(SaveTarget::Web))
    }
}

/// Scratch-file collisions within one session: pickers may hand over the
/// same file name twice (two courses named `course.toml`).
#[cfg(target_arch = "wasm32")]
static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

/// Read a picked blob into `scratch/<file_name>`, de-colliding the name
/// with a numeric suffix. Returns `None` only when the write fails (the
/// add queue then reports it like any other loader error).
#[cfg(target_arch = "wasm32")]
async fn materialize(handle: &FileHandle, scratch: &Path) -> Option<PathBuf> {
    let bytes = handle.read().await;
    learn_core::fs::create_dir_all(scratch).ok()?;
    let name = handle.file_name();
    let dest = unique_dest(scratch, &name);
    learn_core::fs::write(&dest, bytes).ok()?;
    Some(dest)
}

/// `scratch/<name>`, with `-2`, `-3`, … appended while the name is taken.
#[cfg(target_arch = "wasm32")]
fn unique_dest(scratch: &Path, name: &str) -> PathBuf {
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "course".to_owned());
    let ext = Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dest = scratch.join(format!("{stem}{ext}"));
    if !learn_core::fs::exists(&dest) {
        return dest;
    }
    dest = scratch.join(format!("{stem}-{seq}{ext}"));
    while learn_core::fs::exists(&dest) {
        dest = scratch.join(format!(
            "{stem}-{}{ext}",
            SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
    }
    dest
}
