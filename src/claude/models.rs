//! Which Claude model a request goes to. The settings name a model line ("opus"), which always
//! means its newest version: Claude Code resolves the name itself, and for the API the newest
//! one is looked up in the account's own model list (`GET /v1/models`).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The model lines to choose from: name, label, and the version used when the API's model list
/// can't be read (also what Claude Code's choice is compared with, to tell when it is outdated).
pub const LINES: &[(&str, &str, &str)] = &[
    ("opus", "Claude Opus", "claude-opus-5-6"),
    ("sonnet", "Claude Sonnet", "claude-sonnet-5-6"),
    ("haiku", "Claude Haiku", "claude-haiku-5-5"),
    ("fable", "Claude Fable", "claude-fable-5-2"),
];

/// How long a fetched model list is used, and how long to wait after a failed fetch.
const FRESH: Duration = Duration::from_secs(3600);
const RETRY: Duration = Duration::from_secs(300);

/// The line of a model setting: a line name itself, or the id of one of its versions.
pub fn line_of(model: &str) -> Option<&'static str> {
    let m = model.strip_prefix("claude-").unwrap_or(model);
    LINES.iter().map(|l| l.0).find(|l| m.strip_prefix(l).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))
}

/// The version of `line` this rCAD was written for.
pub fn built_in(line: &str) -> Option<&'static str> {
    LINES.iter().find(|l| l.0 == line).map(|l| l.2)
}

/// The version numbers in a model id: 5, 6 for claude-opus-5-6 (a date at the end is not one).
fn version(id: &str) -> Vec<u32> {
    id.split('[').next().unwrap_or("").split('-').filter(|p| p.len() < 4).filter_map(|p| p.parse().ok()).collect()
}

/// "Opus 5.6" for claude-opus-5-6; anything else as it is.
pub fn short_name(id: &str) -> String {
    let Some(line) = line_of(id) else { return id.to_string() };
    let label = LINES.iter().find(|l| l.0 == line).map_or(line, |l| l.1.trim_start_matches("Claude "));
    let v: Vec<String> = version(id).iter().map(u32::to_string).collect();
    if v.is_empty() { label.to_string() } else { format!("{label} {}", v.join(".")) }
}

/// Whether `id` is an older version than the one this rCAD knows of.
pub fn outdated(id: &str) -> bool {
    let v = version(id);
    !v.is_empty() && line_of(id).and_then(built_in).is_some_and(|b| v < version(b))
}

/// The version each line last went to, for the chat panel and the saved chats.
static USED: Mutex<BTreeMap<&'static str, String>> = Mutex::new(BTreeMap::new());

pub fn note_used(id: &str) {
    if let Some(l) = line_of(id) {
        USED.lock().unwrap_or_else(|e| e.into_inner()).insert(l, id.to_string());
    }
}

/// The model id a setting last stood for, once a request has gone out; the setting until then.
pub fn used(setting: &str) -> String {
    match LINES.iter().find(|l| l.0 == setting) {
        Some(l) => USED.lock().unwrap_or_else(|e| e.into_inner()).get(l.0).cloned().unwrap_or_else(|| setting.to_string()),
        None => setting.to_string(),
    }
}

/// What the panel calls a model setting: "Claude Opus 5.6" once a request showed which version
/// it is, "Claude Opus (latest)" before.
pub fn label(setting: &str) -> String {
    let u = used(setting);
    if LINES.iter().any(|l| l.0 == u) {
        format!("Claude {} (latest)", short_name(&u))
    } else if line_of(&u).is_some() {
        format!("Claude {}", short_name(&u))
    } else {
        u
    }
}

/// The newest version of each line in a reply of `GET /v1/models`, leaving out those on their
/// way to retirement.
fn newest(list: &Value) -> BTreeMap<&'static str, String> {
    let mut best: BTreeMap<&'static str, (&str, &str)> = BTreeMap::new();
    for m in list["data"].as_array().into_iter().flatten() {
        let (Some(id), Some(line)) = (m["id"].as_str(), m["line"].as_str()) else { continue };
        let Some(line) = LINES.iter().map(|l| l.0).find(|l| *l == line) else { continue };
        if m["lifecycle"].as_str().is_some_and(|l| l != "active") {
            continue;
        }
        let at = m["created_at"].as_str().unwrap_or("");
        // (the list has the newest first, so the first of two released together stays)
        if best.get(line).is_none_or(|b| at > b.1) {
            best.insert(line, (id, at));
        }
    }
    best.into_iter().map(|(l, (id, _))| (l, id.to_string())).collect()
}

/// The API's newest models, fetched when needed and kept for a while.
#[derive(Default)]
pub struct Latest {
    /// The account the list is for.
    account: String,
    checked: Option<(Instant, Duration)>,
    ids: BTreeMap<&'static str, String>,
    /// Lines whose newest version refused rCAD's requests: they use the built-in one.
    refused: Vec<&'static str>,
}

impl Latest {
    /// Fetch the list again if it is old or for another account. A failure leaves what is known.
    pub fn refresh(&mut self, account: &str, fetch: impl FnOnce() -> Option<Value>) {
        if self.account != account {
            *self = Latest { account: account.to_string(), ..Latest::default() };
        }
        if self.checked.is_some_and(|(at, keep)| at.elapsed() < keep) {
            return;
        }
        let ids = fetch().map(|v| newest(&v)).filter(|m| !m.is_empty());
        self.checked = Some((Instant::now(), if ids.is_some() { FRESH } else { RETRY }));
        if let Some(ids) = ids {
            self.ids = ids;
            self.refused.clear();
        }
    }

    /// The model id for a setting: the newest version for a line name, a full id as it is.
    pub fn id(&self, setting: &str) -> String {
        let Some(&(line, _, built_in)) = LINES.iter().find(|l| l.0 == setting) else { return setting.to_string() };
        if self.refused.contains(&line) {
            return built_in.to_string();
        }
        self.ids.get(line).cloned().unwrap_or_else(|| built_in.to_string())
    }

    /// The built-in version to try when a model picked from the list refuses a request.
    pub fn instead_of(&self, id: &str) -> Option<&'static str> {
        let line = line_of(id)?;
        let b = built_in(line)?;
        (b != id && self.ids.get(line).is_some_and(|i| i == id)).then_some(b)
    }

    pub fn refuse(&mut self, id: &str) {
        self.refused.extend(line_of(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_and_versions() {
        assert_eq!(line_of("opus"), Some("opus"));
        assert_eq!(line_of("claude-fable-5-1"), Some("fable"));
        assert_eq!(line_of("claude-haiku-4-5-20251001"), Some("haiku"));
        assert_eq!(line_of("opusplan"), None);
        assert_eq!(line_of("gpt-5.5"), None);
        assert_eq!(short_name("claude-opus-5-6"), "Opus 5.6");
        assert_eq!(short_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(short_name("claude-opus-6[1m]"), "Opus 6");
        assert_eq!(short_name("my-proxy-model"), "my-proxy-model");
        assert!(outdated("claude-opus-5-5") && outdated("claude-opus-5"));
        assert!(!outdated("claude-opus-5-6") && !outdated("claude-opus-5-10") && !outdated("claude-opus-6") && !outdated("opus"));
        for &(line, _, id) in LINES {
            assert_eq!(line_of(id), Some(line));
        }
    }

    #[test]
    fn the_newest_active_model_of_each_line_is_picked() {
        let m = |id: &str, line: Value, at: &str, life: &str| json!({"id": id, "line": line, "created_at": at, "lifecycle": life});
        let list = json!({"data": [
            m("claude-mythos-7", json!("mythos"), "2027-05-01T00:00:00Z", "active"),
            m("claude-opus-5-6", json!("opus"), "2026-12-21T00:00:00Z", "active"),
            m("claude-opus-6", json!("opus"), "2027-03-01T00:00:00Z", "active"),
            m("claude-sonnet-9", json!("sonnet"), "2027-04-01T00:00:00Z", "deprecated"),
            m("claude-sonnet-5-5", json!("sonnet"), "2026-09-21T00:00:00Z", "active"),
            m("something", Value::Null, "2027-04-01T00:00:00Z", "active"),
        ]});
        let mut l = Latest::default();
        assert_eq!(l.id("opus"), "claude-opus-5-6", "built in until the list is read");
        l.refresh("a", || Some(list.clone()));
        assert_eq!(l.id("opus"), "claude-opus-6");
        assert_eq!(l.id("sonnet"), "claude-sonnet-5-5", "what this account has");
        assert_eq!(l.id("haiku"), "claude-haiku-5-5");
        assert_eq!(l.id("claude-opus-5-5"), "claude-opus-5-5", "a full id stays pinned");
        l.refresh("a", || panic!("still fresh"));
        // a new model that can't take the requests gives way to the known one
        assert_eq!(l.instead_of("claude-opus-6"), Some("claude-opus-5-6"));
        assert_eq!(l.instead_of("claude-haiku-5-5"), None);
        l.refuse("claude-opus-6");
        assert_eq!(l.id("opus"), "claude-opus-5-6");
        // another account has its own list; a failed fetch falls back
        l.refresh("b", || None);
        assert_eq!(l.id("opus"), "claude-opus-5-6");
        assert_eq!(l.id("sonnet"), "claude-sonnet-5-6");
    }
}
