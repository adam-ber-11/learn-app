//! The platform filesystem seam.
//!
//! Native re-exports [`std::fs`] verbatim — every call site behaves
//! exactly as before. `wasm32-unknown-unknown`'s std is stubs (its FS
//! returns "operation not supported on this platform" for everything —
//! DECISIONS "Web build"), so wasm gets an **in-memory directory map**
//! with a `std::fs`-shaped API: the course-file flows (add / merge /
//! rename / remove / backup zip) run unchanged on top of it, and
//! `crates/learn-web`'s storage layer persists the map to localStorage.
//!
//! Only the surface the app uses is implemented (write / read /
//! read_to_string / copy / remove_file / remove_dir_all /
//! create_dir(_all) / read_dir / canonicalize / `File`), plus the
//! [`exists`] / [`is_dir`] / [`is_file`] helpers — `Path`'s own methods
//! are stubs on wasm too, so call sites go through these.

use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
pub use std::fs::{
    File, canonicalize, copy, create_dir, create_dir_all, read, read_dir, read_to_string,
    remove_dir_all, remove_file, write,
};

/// Does `path` exist (file or directory)?
#[cfg(not(target_arch = "wasm32"))]
pub fn exists(path: &Path) -> bool {
    path.exists()
}

/// Is `path` a directory?
#[cfg(not(target_arch = "wasm32"))]
pub fn is_dir(path: &Path) -> bool {
    path.is_dir()
}

/// Is `path` a regular file?
#[cfg(not(target_arch = "wasm32"))]
pub fn is_file(path: &Path) -> bool {
    path.is_file()
}

// ---------------------------------------------------------------------------
// wasm: the in-memory directory map
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
pub use mem::{
    File, canonicalize, copy, create_dir, create_dir_all, read, read_dir, read_to_string,
    remove_dir_all, remove_file, write,
};

/// Does `path` exist (file or directory)?
#[cfg(target_arch = "wasm32")]
pub fn exists(path: &Path) -> bool {
    mem::contains(path)
}

/// Is `path` a directory?
#[cfg(target_arch = "wasm32")]
pub fn is_dir(path: &Path) -> bool {
    mem::is_dir(path)
}

/// Is `path` a regular file?
#[cfg(target_arch = "wasm32")]
pub fn is_file(path: &Path) -> bool {
    mem::is_file(path)
}

#[cfg(target_arch = "wasm32")]
mod mem {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::{self, Read, Write};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    type FileCell = Rc<RefCell<Vec<u8>>>;

    thread_local! {
        static FILES: RefCell<HashMap<PathBuf, FileCell>> = RefCell::new(HashMap::new());
        static DIRS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    fn not_found(path: &Path) -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "no such file in the in-memory FS")
            .with_context_path(path)
    }

    trait ContextPath {
        fn with_context_path(self, path: &Path) -> io::Error;
    }
    impl ContextPath for io::Error {
        fn with_context_path(self, path: &Path) -> io::Error {
            io::Error::new(self.kind(), format!("{}: {}", self, path.display()))
        }
    }

    /// Insert `path` and every ancestor into the directory set.
    fn note_dir(path: &Path) {
        DIRS.with(|dirs| {
            let mut dirs = dirs.borrow_mut();
            if !dirs.iter().any(|d| d == path) {
                dirs.push(path.to_path_buf());
            }
        });
        if let Some(parent) = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty() && *p != path)
        {
            note_dir(parent);
        }
    }

    pub fn create_dir<P: AsRef<Path>>(path: P) -> io::Result<()> {
        note_dir(path.as_ref());
        Ok(())
    }

    pub fn create_dir_all<P: AsRef<Path>>(path: P) -> io::Result<()> {
        note_dir(path.as_ref());
        Ok(())
    }

    pub fn write<P: AsRef<Path>, V: AsRef<[u8]>>(path: P, bytes: V) -> io::Result<()> {
        let path = path.as_ref();
        note_dir(path.parent().unwrap_or(path));
        let bytes = bytes.as_ref();
        FILES.with(|files| {
            files
                .borrow_mut()
                .insert(path.to_path_buf(), Rc::new(RefCell::new(bytes.to_vec())));
        });
        Ok(())
    }

    pub fn read<P: AsRef<Path>>(path: P) -> io::Result<Vec<u8>> {
        let path = path.as_ref();
        FILES.with(|files| {
            files
                .borrow()
                .get(path)
                .map(|cell| cell.borrow().clone())
                .ok_or_else(|| not_found(path))
        })
    }

    pub fn read_to_string<P: AsRef<Path>>(path: P) -> io::Result<String> {
        let bytes = read(path)?;
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn copy<P: AsRef<Path>, Q: AsRef<Path>>(from: P, to: Q) -> io::Result<u64> {
        let bytes = read(from)?;
        write(to, &bytes)?;
        Ok(bytes.len() as u64)
    }

    pub fn remove_file<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let path = path.as_ref();
        let removed = FILES.with(|files| files.borrow_mut().remove(path).is_some());
        if removed {
            Ok(())
        } else {
            Err(not_found(path))
        }
    }

    pub fn remove_dir_all<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let prefix = path.as_ref();
        FILES.with(|files| {
            files.borrow_mut().retain(|p, _| !p.starts_with(prefix));
        });
        DIRS.with(|dirs| {
            dirs.borrow_mut().retain(|p| !p.starts_with(prefix));
        });
        Ok(())
    }

    pub fn contains(path: &Path) -> bool {
        FILES.with(|files| files.borrow().contains_key(path))
            || DIRS.with(|dirs| dirs.borrow().iter().any(|d| d == path))
    }

    pub fn is_dir<P: AsRef<Path>>(path: P) -> bool {
        let path = path.as_ref();
        DIRS.with(|dirs| dirs.borrow().iter().any(|d| d == path))
    }

    pub fn is_file<P: AsRef<Path>>(path: P) -> bool {
        let path = path.as_ref();
        FILES.with(|files| files.borrow().contains_key(path))
    }

    /// The emulated FS has no real paths — identity is canonical.
    pub fn canonicalize<P: AsRef<Path>>(path: P) -> io::Result<PathBuf> {
        Ok(path.as_ref().to_path_buf())
    }

    /// A directory listing: the immediate children (files + dirs), sorted
    /// by path, as [`DirEntry`]s.
    pub fn read_dir(path: &Path) -> io::Result<ReadDir> {
        let mut children: Vec<PathBuf> = Vec::new();
        FILES.with(|files| {
            for p in files.borrow().keys() {
                if p.parent() == Some(path) {
                    children.push(p.clone());
                }
            }
        });
        DIRS.with(|dirs| {
            for d in dirs.borrow().iter() {
                if d.parent() == Some(path) && !children.contains(d) {
                    children.push(d.clone());
                }
            }
        });
        children.sort();
        Ok(ReadDir {
            inner: children
                .into_iter()
                .map(DirEntry::new)
                .collect::<Vec<_>>()
                .into_iter(),
        })
    }

    pub struct DirEntry {
        path: PathBuf,
    }

    impl DirEntry {
        fn new(path: PathBuf) -> Self {
            Self { path }
        }
        /// The entry's full path (owned, like std's `DirEntry::path`).
        pub fn path(&self) -> PathBuf {
            self.path.clone()
        }
        /// The entry's file name (owned, like std's).
        pub fn file_name(&self) -> std::ffi::OsString {
            self.path
                .file_name()
                .map(|n| n.to_owned())
                .unwrap_or_default()
        }
    }

    /// An open directory — mirrors `crate::fs::ReadDir`'s iterator shape.
    pub struct ReadDir {
        inner: std::vec::IntoIter<DirEntry>,
    }

    impl Iterator for ReadDir {
        type Item = io::Result<DirEntry>;
        fn next(&mut self) -> Option<Self::Item> {
            self.inner.next().map(Ok)
        }
    }

    /// An open file over an in-memory buffer: `File::create` inserts a
    /// fresh buffer, `File::open` borrows the stored one. Writes extend at
    /// the cursor (overwriting in place), reads advance it — the `std::fs`
    /// shape the backup zip needs.
    pub struct File {
        cell: FileCell,
        pos: usize,
    }

    impl File {
        pub fn create(path: &Path) -> io::Result<File> {
            note_dir(path.parent().unwrap_or(path));
            let cell = Rc::new(RefCell::new(Vec::new()));
            FILES.with(|files| {
                files.borrow_mut().insert(path.to_path_buf(), cell.clone());
            });
            Ok(File { cell, pos: 0 })
        }

        pub fn open(path: &Path) -> io::Result<File> {
            let cell = FILES
                .with(|files| files.borrow().get(path).cloned())
                .ok_or_else(|| not_found(path))?;
            Ok(File { cell, pos: 0 })
        }
    }

    impl Write for File {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut cell = self.cell.borrow_mut();
            let end = cell.len().max(self.pos);
            cell.resize(end + buf.len(), 0);
            cell[self.pos..self.pos + buf.len()].copy_from_slice(buf);
            self.pos += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for File {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let cell = self.cell.borrow();
            let n = buf.len().min(cell.len().saturating_sub(self.pos));
            buf[..n].copy_from_slice(&cell[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    /// The backup zip needs `Seek` (the std `File` has it; the emulated
    /// one gets it over the same buffer).
    impl std::io::Seek for File {
        fn seek(&mut self, pos: std::io::SeekFrom) -> io::Result<u64> {
            let len = self.cell.borrow().len();
            let target: i64 = match pos {
                std::io::SeekFrom::Start(n) => n as i64,
                std::io::SeekFrom::End(n) => len as i64 + n,
                std::io::SeekFrom::Current(n) => self.pos as i64 + n,
            };
            if target < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "seek before the start of the in-memory file",
                ));
            }
            self.pos = target as usize;
            Ok(target as u64)
        }
    }
}
