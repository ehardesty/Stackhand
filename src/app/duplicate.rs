//! Advisory session detection. Participants try to keep a shared lock, including
//! a second session that outlives the first. The file itself is never a signal.
use std::fs::File;
use std::path::Path;

pub(super) struct SessionLock {
    _file: File,
    pub duplicate: bool,
}

#[cfg(unix)]
pub(super) fn acquire(base: &Path) -> std::io::Result<SessionLock> {
    use std::fs::{OpenOptions, TryLockError};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    // FNV-1a gives identical filenames across Rust versions.
    let hash = base
        .canonicalize()?
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |acc, byte| {
            (acc ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let path = std::env::temp_dir().join(format!("stackhand-{uid}-{hash:016x}.lock"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let mut duplicate = match file.try_lock() {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(error)) => return Err(error),
    };
    // A simultaneous launch can briefly hold the exclusive lock while
    // converting to shared. Keep the warning even if that session stalls.
    for attempt in 0..=5 {
        match file.try_lock_shared() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {
                duplicate = true;
                if attempt < 5 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
    Ok(SessionLock {
        _file: file,
        duplicate,
    })
}

#[cfg(not(unix))]
pub(super) fn acquire(_: &Path) -> std::io::Result<SessionLock> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, unix))]
#[test]
fn duplicate_remains_visible_after_the_first_session_closes() {
    let base = std::env::current_exe().unwrap();
    let first = acquire(&base).unwrap();
    assert!(!first.duplicate);
    let second = acquire(&base).unwrap();
    assert!(second.duplicate);
    drop(first);
    assert!(acquire(&base).unwrap().duplicate);
    drop(second);
    assert!(!acquire(&base).unwrap().duplicate);
}
