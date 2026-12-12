//! One confirmed immutable snapshot, written off the terminal event loop.
use super::*;
use crate::output::{LineFilter, LogLines};
use std::{
    fs::OpenOptions,
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) type Completion = mpsc::Receiver<io::Result<PathBuf>>;

impl ProjectInteraction {
    pub(super) fn export_key(
        &mut self,
        event: &Event,
        output: &RetainedOutput,
    ) -> Option<InputResult> {
        if !matches!(self.panel, Panel::Export) {
            return None;
        }
        if let Event::Key(key) = event
            && key.kind == KeyEventKind::Press
            && key.code == KeyCode::Char('y')
            && key.modifiers.is_empty()
        {
            self.panel = Panel::Closed;
            let snapshot = output.clone();
            let filter = self.logs[self.selected].export_filter();
            let scope = if self.combined() {
                "Combined Logs".into()
            } else {
                self.nav.name(self.selected).to_string()
            };
            let title = format!(
                "Stackhand · {scope} · {}{} · {}",
                if self.reading.current {
                    "current Run"
                } else {
                    "retained Runs"
                },
                if filter.is_some() { " · filtered" } else { "" },
                if self.reading.hide_time {
                    "timestamps hidden"
                } else {
                    "UTC timestamps"
                }
            );
            let (send, receive) = mpsc::channel();
            match std::thread::Builder::new()
                .name("logs-export".into())
                .spawn(move || {
                    let id = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    let path = std::env::temp_dir()
                        .join(format!("stackhand-{}-{id}.log", std::process::id()));
                    let _ =
                        send.send(write(&path, &title, &snapshot, filter.as_ref()).map(|_| path));
                }) {
                Ok(_) => {
                    self.export = Some(receive);
                    self.notice = Some("Exporting Logs…".into());
                }
                Err(e) => self.notice = Some(format!("Export failed · {e}")),
            }
            return Some(InputResult::Changed);
        }
        None
    }
    pub(super) fn poll_export(&mut self) -> bool {
        let Some(rx) = self.export.as_ref() else {
            return false;
        };
        let message = match rx.try_recv() {
            Ok(Ok(path)) => {
                let message = format!("Saved {}", path.display());
                self.reading.last_export = Some(path);
                message
            }
            Ok(Err(e)) => format!("Export failed · {e}"),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => "Export stopped".into(),
        };
        self.export = None;
        self.notice = Some(message);
        true
    }
}
fn write(
    path: &Path,
    title: &str,
    output: &RetainedOutput,
    filter: Option<&LineFilter>,
) -> io::Result<()> {
    // Publish the final name only after flushing the complete snapshot.
    // A hard link, unlike rename, never replaces an existing destination.
    let partial = path.with_extension("log.partial");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    let result = (|| {
        let mut writer = BufWriter::new(file);
        writeln!(writer, "{title}")?;
        for start in (0..output.total_lines()).step_by(128) {
            for row in output.display_range(start, (start + 128).min(output.total_lines())) {
                if !row.marker
                    && filter.is_some_and(|f| !f.matches(&row.text[row.content_offset..]))
                {
                    continue;
                }
                writeln!(writer, "{}", row.text)?;
            }
        }
        writer.flush()?;
        std::fs::hard_link(&partial, path)
    })();
    let _ = std::fs::remove_file(&partial);
    result
}

#[test]
fn export_preserves_markers_filters_content_and_refuses_to_overwrite() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let path = std::env::temp_dir().join(format!(
        "stackhand-export-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let outputs = crate::output::OutputViews::new(1);
    let app = outputs.for_process(0).unwrap();
    app.mark_run(1);
    app.append(
        1,
        crate::runtime::OutputStream::Stdout,
        b"hidden\nshow me\n",
    );
    write(
        &path,
        "test",
        &app.snapshot(),
        LineFilter::parse("show").as_ref(),
    )
    .unwrap();
    assert_eq!(
        write(&path, "replace", &app.snapshot(), None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    let contents = fs::read_to_string(&path).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(path).unwrap();
    assert!(
        contents.contains("Run 1 started")
            && contents.contains("show me")
            && !contents.contains("hidden")
    );
}
