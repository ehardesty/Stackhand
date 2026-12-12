//! A locked registration identifies the exact checkout even if the socket
//! cannot be reached. Publish only after bind. A crash releases the lock.
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::os::unix::{
    fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    net::{UnixListener, UnixStream},
};
use std::path::{Path, PathBuf};

use super::{VERSION, args::valid_id};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Session {
    pub id: String,
    pub version: u32,
    pub pid: Option<u32>,
    pub started_at_ms: Option<i64>,
    pub checkout: Option<PathBuf>,
    pub base: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(rename = "override")]
    pub local: Option<PathBuf>,
    pub profile: Option<String>,
    pub base_profile: Option<String>,
}

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

pub(super) fn directory() -> io::Result<PathBuf> {
    let dir = PathBuf::from(format!("/tmp/stackhand-{}", uid()));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != uid() || m.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

pub(super) fn same_user(stream: &UnixStream) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let peer = rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw();
    #[cfg(not(target_os = "linux"))]
    let peer = {
        use std::os::fd::AsRawFd;
        let (mut user, mut group) = (0, 0);
        // SAFETY: the stream is live and both credential outputs are writable.
        if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) } != 0 {
            return Err(io::Error::last_os_error());
        }
        user
    };
    if peer != uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub(super) fn id() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::ErrorKind::Other)?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

pub(super) struct Registration {
    pub session: Session,
    socket: PathBuf,
    lock: Option<File>,
}
impl Drop for Registration {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.socket.with_extension("json"));
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_file(self.socket.with_extension("new"));
    }
}

impl Registration {
    pub fn bind(
        sources: crate::ResolutionSources,
        base_profile: String,
    ) -> io::Result<(Self, UnixListener)> {
        let base = sources.base.canonicalize()?;
        let session = Session {
            id: id()?,
            version: VERSION,
            pid: Some(std::process::id()),
            started_at_ms: Some(
                (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
            ),
            checkout: Some(base.parent().unwrap_or(&base).into()),
            base: Some(base),
            result: None,
            local: sources.local,
            profile: sources.profile,
            base_profile: Some(base_profile),
        };
        let socket = directory()?.join(format!("{}.sock", session.id));
        let listener = UnixListener::bind(&socket)?;
        let mut reg = Self {
            session,
            socket,
            lock: None,
        };
        fs::set_permissions(&reg.socket, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        reg.publish()?;
        Ok((reg, listener))
    }

    // Lock the replacement before publishing it. Readers never see a
    // half-written registration when the developer changes Profile.
    pub fn publish(&mut self) -> io::Result<()> {
        let tmp = self.socket.with_extension("new");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        file.try_lock().map_err(io::Error::from)?;
        serde_json::to_writer(&mut file, &self.session)?;
        fs::rename(tmp, self.socket.with_extension("json"))?;
        self.lock = Some(file);
        Ok(())
    }
}

fn registration(path: &Path, id: &str, retry: bool) -> io::Result<Option<Session>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != uid() || m.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let stale = match f.try_lock() {
        Ok(()) if retry && f.metadata()?.nlink() == 0 => return registration(path, id, false),
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(e)) => return Err(e),
    };
    let parsed = serde_json::from_reader::<_, Session>((&f).take(65536));
    if stale {
        // Only reap a registration we recognize, while holding its lock.
        if parsed.is_ok_and(|s| s.id == id && s.version == VERSION) {
            let _ = fs::remove_file(path.with_extension("sock"));
            let _ = fs::remove_file(path.with_extension("new"));
            let _ = fs::remove_file(path);
        }
        return Ok(None);
    }
    let mut info = match parsed {
        Ok(s) if s.id == id && s.base.is_some() => s,
        _ => Session {
            id: id.into(),
            ..Session::default()
        },
    };
    info.result = (info.version != VERSION).then(|| "incompatible".to_string());
    Ok(Some(info))
}

pub(super) fn list(dir: &Path, prefix: Option<&str>) -> io::Result<Vec<Session>> {
    let mut sessions = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| valid_id(s))
        else {
            continue;
        };
        if path.extension().is_none_or(|ext| ext != "json")
            || prefix.is_some_and(|p| !id.starts_with(p))
        {
            continue;
        }
        // A socket or device may fail to open before the descriptor checks.
        let info = match entry.file_type() {
            Ok(kind) if kind.is_file() => registration(&path, id, true),
            Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
            Err(e) => Err(e),
        };
        match info {
            Ok(Some(info)) => sessions.push(info),
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e)
                if e.kind() == io::ErrorKind::PermissionDenied
                    || e.raw_os_error() == Some(libc::ELOOP) =>
            {
                // Never use untrusted metadata. Keep the ID in the candidate
                // set so an unsafe entry cannot make a prefix look unique.
                sessions.push(Session {
                    id: id.into(),
                    result: Some("permission_denied".into()),
                    ..Session::default()
                });
            }
            Err(e) => return Err(e),
        }
    }
    sessions.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(sessions)
}
