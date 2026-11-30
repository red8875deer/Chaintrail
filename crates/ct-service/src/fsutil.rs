//! Safe writes of the user's own files (labels, case files): atomic replacement with a
//! backup, and a lock file so two writers (two windows, the app and the CLI) never lose each
//! other's changes.

use std::path::{Path, PathBuf};

use crate::error::{Result, ServiceError};

/// Write `contents` to `path` so that readers see the old file or the new one, never half
/// of one: a temporary file in the same folder, synced, then renamed over it. The previous
/// version is kept as `<name>.bak`.
pub fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    // Unique per write, not only per process: two threads never share a temporary file.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    {
        let mut f = std::fs::File::create(&tmp)?;
        if let Err(e) = f.write_all(contents.as_ref()).and_then(|_| f.sync_all()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if path.exists() {
        let _ = std::fs::copy(path, dir.join(format!("{name}.bak")));
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    // The rename itself is kept through a power cut only once the folder is synced (Unix;
    // Windows has no handle for it and makes renames durable by itself).
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Holds a lock file while a file is read, changed and written. A lock left by a crash is
/// taken over after 30 seconds.
pub(crate) struct FileLock(PathBuf);

impl FileLock {
    /// Takes `lock` (waiting up to 5 seconds); `busy` is the message when it stays taken.
    pub(crate) fn acquire(lock: PathBuf, busy: &str) -> Result<Self> {
        for _ in 0..100 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock)
            {
                Ok(_) => return Ok(FileLock(lock)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&lock)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(30));
                    if stale {
                        let _ = std::fs::remove_file(&lock);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(ServiceError::internal(busy))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
