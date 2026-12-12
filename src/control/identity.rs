//! Client-side labels. Only the canonical base path and session ID route requests.
use super::{args::SHORT_ID, registry::Session};
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub(super) fn matches(session: &Session, base: Option<&Path>, selector: Option<&str>) -> bool {
    match selector {
        Some(prefix) => session.id.starts_with(prefix),
        None => base.is_some() && session.base.as_deref() == base,
    }
}

// Registrations are sorted by full ID. Only the neighbours can share
// a longer prefix. Determine uniqueness before filtering by checkout.
fn short_id(sessions: &[Session], index: usize) -> &str {
    let id = &sessions[index].id;
    let mut len = SHORT_ID;
    for other in [
        index.checked_sub(1).and_then(|i| sessions.get(i)),
        sessions.get(index + 1),
    ]
    .into_iter()
    .flatten()
    {
        let shared = id
            .bytes()
            .zip(other.id.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        len = len.max(shared + 1);
    }
    &id[..len.min(id.len())]
}

pub(super) fn describe(row: &mut Value, sessions: &[Session], index: usize, base: Option<&Path>) {
    let s = &sessions[index];
    let checkout = s.checkout.as_deref();
    let git = checkout.and_then(worktree);
    row["short_id"] = json!(short_id(sessions, index));
    row["matches_cwd"] = json!(matches(s, base, None));
    row["directory_name"] = json!(checkout.and_then(Path::file_name).and_then(|s| s.to_str()));
    row["pid"] = json!(s.pid);
    row["started_at_ms"] = json!(s.started_at_ms);
    row["worktree"] = json!(git.as_ref().map(|g| g.root));
    row["branch"] = json!(git.as_ref().and_then(|g| g.branch.as_deref()));
    row["detached_head"] = json!(git.as_ref().and_then(|g| g.detached.as_deref()));
}

pub(super) fn entry(sessions: &[Session], index: usize, base: Option<&Path>) -> Value {
    let s = &sessions[index];
    let mut row = json!(s);
    describe(&mut row, sessions, index, base);
    row
}

struct Worktree<'a> {
    root: &'a Path,
    branch: Option<String>,
    detached: Option<String>,
}

// Read only the worktree's own HEAD. A linked checkout's .git file
// points at its private directory, not the common repository HEAD.
// Never invoke a program or consult the caller's GIT_DIR for a label.
fn worktree(checkout: &Path) -> Option<Worktree<'_>> {
    for root in checkout.ancestors() {
        let marker = root.join(".git");
        let meta = match marker.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other.ok()?,
        };
        let mut git = Worktree {
            root,
            branch: None,
            detached: None,
        };
        if let Some(head) = read_head(&marker, &meta) {
            if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
                // Reftable repositories use a placeholder refs/heads/.invalid.
                if !branch.contains(char::is_whitespace)
                    && branch
                        .split('/')
                        .all(|part| !part.is_empty() && !part.starts_with('.'))
                {
                    git.branch = Some(branch.into());
                }
            } else if matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit()) {
                git.detached = Some(head);
            }
        }
        return Some(git);
    }
    None
}

fn read_head(marker: &Path, meta: &std::fs::Metadata) -> Option<String> {
    if meta.is_dir() {
        return git_line(&marker.join("HEAD"));
    }
    if !meta.is_file() {
        return None;
    }
    let pointer = git_line(marker)?;
    let path = pointer.strip_prefix("gitdir: ").filter(|s| !s.is_empty())?;
    git_line(&marker.parent()?.join(path).join("HEAD"))
}

fn git_line(path: &Path) -> Option<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(8193).read_to_string(&mut text).ok()?;
    if text.len() > 8192 {
        return None;
    }
    let line = text.trim_end_matches(['\r', '\n']);
    (!line.contains(char::is_control)).then(|| line.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_collision_across_checkouts_cannot_be_resolved_by_the_callers_path() {
        let sessions = ["abcdef0123", "abcdef0124", "abcdef0199"].map(|prefix| {
            serde_json::from_value::<Session>(json!({
                "id":format!("{prefix:0<32}"),"version":1,"base":format!("/{prefix}/stackhand.yaml")
            }))
            .unwrap()
        });
        let base = sessions[0].base.as_deref();
        let select = |id| {
            sessions
                .iter()
                .filter(|s| matches(s, base, Some(id)))
                .count()
        };
        assert_eq!(select("abcdef01"), 3);
        assert_eq!(select("abcdef012"), 2);
        for (i, s) in sessions.iter().enumerate() {
            let short = short_id(&sessions, i);
            assert_eq!(select(short), 1);
            assert!(matches(s, base, Some(short)));
        }
    }
}
