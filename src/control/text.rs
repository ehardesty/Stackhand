//! Text uses the same allowlisted fields as the versioned JSON output.
use serde_json::Value;
use std::fmt::Write;

fn field(v: &Value) -> String {
    if v.is_null() {
        return "-".into();
    }
    let Some(text) = v.as_str() else {
        return v.to_string();
    };
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_control() {
            out.extend(ch.escape_default());
        } else {
            out.push(ch);
        }
    }
    out
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn checks(line: &mut String, p: &Value) {
    for key in ["readiness", "liveness"] {
        let check = &p[key];
        if !check.is_null() {
            let _ = write!(
                line,
                "  {key} {} {}",
                field(&check["kind"]),
                field(&check["state"])
            );
            let failure = &check["last_failure"];
            match failure["result"].as_str() {
                Some("exit") => {
                    let _ = write!(line, " (last exit {})", failure["code"]);
                }
                Some("http_status") => {
                    let _ = write!(line, " (last HTTP status {})", failure["code"]);
                }
                Some("timeout") => line.push_str(" (last failure timed out)"),
                Some("connection_refused") => line.push_str(" (connection refused)"),
                _ => {}
            }
            for child in items(&check["children"]) {
                let _ = write!(
                    line,
                    " [{} {}]",
                    field(&child["kind"]),
                    field(&child["state"])
                );
            }
        }
    }
}

fn process(p: &Value) -> String {
    let mut line = format!(
        "{}  {}  {}  desired {}  run {}  profile {} → {}",
        field(&p["name"]),
        field(&p["kind"]),
        field(&p["lifecycle"]),
        field(&p["desired"]),
        field(&p["run"]),
        field(&p["current_profile"]),
        field(&p["next_profile"])
    );
    if p["enabled"] == false {
        line.push_str("  disabled");
    }
    checks(&mut line, p);
    if !p["failure"].is_null() {
        let _ = write!(line, "  {}", field(&p["failure"]));
    }
    if !p["latest"].is_null() {
        let last = &p["latest"];
        let _ = write!(
            line,
            "  last #{} {} exit {}",
            field(&last["run"]),
            field(&last["result"]),
            field(&last["exit_code"])
        );
    }
    let retry = &p["retry"];
    if retry["used"] != 0 || !retry["next_attempt_ms"].is_null() {
        let _ = write!(line, "  retries {}/{}", retry["used"], retry["limit"]);
    }
    let ports = &p["listening"];
    if ports.is_null() {
        line.push_str("  ports unavailable");
    } else {
        let _ = write!(line, "  ports {}", field(&ports["ports"]));
        if ports["best_effort"] == true || ports["omitted"] != 0 {
            line.push_str(" (incomplete)");
        }
    }
    line
}

fn session_title(s: &Value) -> String {
    if s["result"] == "permission_denied" {
        return format!("{}  permission denied", field(&s["short_id"]));
    }
    let mut title = format!("{}  {}", field(&s["short_id"]), field(&s["directory_name"]));
    if let Some(head) = s["detached_head"].as_str() {
        let _ = write!(title, "  detached {:.12}", head);
    } else if !s["branch"].is_null() {
        let _ = write!(title, "  [{}]", field(&s["branch"]));
    }
    let profile = s["profile"]
        .as_str()
        .unwrap_or_else(|| s["base_profile"].as_str().unwrap_or("base"));
    let _ = write!(title, "  profile {}", field(&Value::from(profile)));
    if let Some(pid) = s["pid"].as_u64() {
        let _ = write!(title, "  PID {pid}");
    }
    if let Some(ms) = s["started_at_ms"].as_i64()
        && let Ok(t) = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
    {
        let _ = write!(
            title,
            "  started {} {:02}:{:02}:{:02} UTC",
            t.date(),
            t.hour(),
            t.minute(),
            t.second()
        );
    }
    if s["version"] != super::VERSION {
        title.push_str("  incompatible");
    }
    title
}

fn paths(lines: &mut Vec<String>, s: &Value) {
    if !s["base"].is_null() {
        lines.push(format!("    {}", field(&s["base"])));
    }
    if !s["worktree"].is_null() && s["worktree"] != s["checkout"] {
        lines.push(format!("    worktree {}", field(&s["worktree"])));
    }
    if !s["override"].is_null() {
        lines.push(format!("    override {}", field(&s["override"])));
    }
}

pub(super) fn render(v: &Value, show_session: bool) -> String {
    if let Some(help) = v["help"].as_str() {
        return help.into();
    }
    if v["records"].is_null()
        && let Some(cursor) = v["cursor"].as_str()
    {
        return cursor.into();
    }
    let mut lines = Vec::new();
    if !v["short_id"].is_null() {
        lines.push(format!("Session {}", session_title(v)));
        paths(&mut lines, v);
    } else if show_session && !v["session"].is_null() {
        let mut title = format!("Session {}", field(&v["session"]));
        if !v["targets"].is_null() {
            let _ = write!(title, "  request {}", field(&v["request_id"]));
        }
        lines.push(title);
        paths(&mut lines, v);
    }
    if v["exit"] != 0 {
        let message = match v["result"].as_str().unwrap_or_default() {
            "busy" => "Session at capacity. Retry later.",
            "missing" => "No matching TUI session. Check stackhand sessions.",
            "ambiguous" => "Multiple sessions match. Select one with --session ID.",
            "permission_denied" => {
                "Access denied. Check the Stackhand socket directory and sandbox permissions."
            }
            "unknown_outcome" => "The reply was lost. Check status and Logs before retrying.",
            "usage" => "Invalid arguments. Run stackhand --help.",
            "gap" => {
                "History was lost. Read the retained records and resume with the returned cursor."
            }
            _ => "",
        };
        lines.push(
            format!("{} {message}", field(&v["result"]))
                .trim_end()
                .into(),
        );
    }
    if let Some(dir) = v["directory"].as_str() {
        lines.push(format!(
            "{} session(s) in {dir}",
            items(&v["sessions"]).len()
        ));
    }
    for s in items(&v["sessions"]) {
        let marker = if s["matches_cwd"] == true { '*' } else { ' ' };
        lines.push(format!("{marker} {}", session_title(s)));
        paths(&mut lines, s);
    }
    for p in items(&v["processes"]) {
        lines.push(process(p));
    }
    for d in items(&v["why"]["unsatisfied"]) {
        let effect = if d["effect"] == "next_start_only" {
            "stays active. A new start needs"
        } else {
            "waits for"
        };
        lines.push(format!(
            "  {} {effect} {} ({})",
            field(&d["from"]),
            field(&d["dependency"]["name"]),
            field(&d["condition"])
        ));
        lines.push(format!("    {}", process(&d["dependency"])));
    }
    if v["why"]["omitted"] == true {
        lines.push("Additional branches omitted".into());
    }
    for t in items(&v["targets"]) {
        let mut line = format!("{}  {}", field(&t["name"]), field(&t["result"]));
        for key in [
            "reason",
            "previous_run",
            "first_run",
            "run",
            "exit_code",
            "failure",
            "blocked_on",
        ] {
            if !(t[key].is_null() || key == "first_run" && t[key] == t["run"]) {
                let _ = write!(line, "  {key} {}", field(&t[key]));
            }
        }
        checks(&mut line, t);
        lines.push(line);
    }
    for key in ["unknown", "gap", "expired", "unavailable"] {
        if !items(&v[key]).is_empty() {
            lines.push(format!("{key} {}", field(&v[key])));
        }
    }
    if let Some(records) = v["records"].as_array() {
        for r in records {
            let stream = if r["marker"].is_null() {
                &r["stream"]
            } else {
                &r["marker"]
            };
            lines.push(format!(
                "{} [{} #{} {} @{}{}] {}",
                field(&r["timestamp_ms"]),
                field(&r["process"]),
                field(&r["run"]),
                field(stream),
                field(&r["sequence"]),
                if r["partial"] == true { " partial" } else { "" },
                field(&r["text"])
            ));
        }
        if v["truncated"] == true {
            lines.push("Output truncated".into());
        }
        if records.is_empty() && v["exit"] == 0 {
            lines.push("No matching retained records".into());
        }
        if v["incremental"] == true || v["result"] == "gap" {
            lines.push(format!(
                "more {}  cursor {}",
                v["more"],
                field(&v["cursor"])
            ));
        }
    }
    lines.join("\n")
}
