//! Which Claude model a request goes to. The models to choose from are the ones the account
//! has: Claude Code's own list, or the API's (`GET /v1/models`). The newest of a line is chosen
//! by the line's name ("opus"), which always means its newest version: Claude Code resolves the
//! name itself, and for the API it is looked up in the list. An older one is chosen by its id.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The model lines rCAD knows of itself, for when the account's list can't be read: name, label
/// and version (also what Claude Code's choice is compared with, to tell when it is outdated).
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

/// A model to choose in the settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// What the setting becomes: a line name for its newest version, an id for an older one.
    pub setting: String,
    pub name: String,
    pub older: bool,
    /// The effort levels it takes; empty when it has none.
    pub efforts: Vec<String>,
}

/// The choices when the account's list isn't there.
pub fn known_choices() -> Vec<Choice> {
    LINES.iter().map(|l| Choice { setting: l.0.into(), name: label(l.0), older: false, efforts: super::EFFORTS.iter().map(|e| e.to_string()).collect() }).collect()
}

/// The models of Claude Code's `initialize` reply. Its "default" is left out: it is one of the others.
pub fn claude_code_choices(reply: &Value) -> Vec<Choice> {
    let mut out = vec![];
    for m in reply["models"].as_array().into_iter().flatten() {
        let (Some(value), Some(name)) = (m["value"].as_str(), m["displayName"].as_str()) else { continue };
        if value == "default" {
            continue;
        }
        let strings = |v: &Value| v.as_array().into_iter().flatten().filter_map(|e| e.as_str().map(String::from)).collect();
        out.push(Choice { setting: value.into(), name: format!("Claude {}", name.trim_start_matches("Claude ")), older: value.starts_with("claude-"), efforts: strings(&m["supportedEffortLevels"]) });
        if let (false, Some(id)) = (value.starts_with("claude-"), m["resolvedModel"].as_str()) {
            note_used(id);
        }
    }
    out.sort_by_key(|c| c.older);
    out
}

/// Whether a model in the API's list takes the requests rCAD sends and isn't being retired.
fn usable(m: &Value) -> bool {
    m["lifecycle"].as_str().is_none_or(|l| l == "active") && m["capabilities"]["thinking"]["types"]["adaptive"]["supported"] != false
}

/// The models of a `GET /v1/models` reply: the newest of each line, then the older ones.
pub fn api_choices(list: &Value) -> Vec<Choice> {
    let newest = newest(list);
    let mut out = vec![];
    for m in list["data"].as_array().into_iter().flatten().filter(|m| usable(m)) {
        let Some(id) = m["id"].as_str() else { continue };
        let line = m["line"].as_str().filter(|l| newest.get(*l).is_some_and(|n| n == id));
        let effort = &m["capabilities"]["effort"];
        let efforts = super::EFFORTS.iter().filter(|e| effort[**e]["supported"] != false).map(|e| e.to_string()).collect();
        out.push(Choice { setting: line.unwrap_or(id).into(), name: m["display_name"].as_str().unwrap_or(id).into(), older: line.is_none(), efforts });
        if line.is_some() {
            note_used(id);
        }
    }
    out.sort_by_key(|c| c.older);
    out
}

/// The newest usable version of each line in a reply of `GET /v1/models`.
fn newest(list: &Value) -> BTreeMap<String, String> {
    let mut best: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for m in list["data"].as_array().into_iter().flatten().filter(|m| usable(m)) {
        let (Some(id), Some(line)) = (m["id"].as_str(), m["line"].as_str()) else { continue };
        let at = m["created_at"].as_str().unwrap_or("");
        // (the list has the newest first, so the first of two released together stays)
        if best.get(line).is_none_or(|b| at > b.1) {
            best.insert(line, (id, at));
        }
    }
    best.into_iter().map(|(l, (id, _))| (l.to_string(), id.to_string())).collect()
}

/// The API's newest models, fetched when needed and kept for a while.
#[derive(Default)]
pub struct Latest {
    /// The account the list is for.
    account: String,
    checked: Option<(Instant, Duration)>,
    ids: BTreeMap<String, String>,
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
        let known = built_in(setting);
        match self.ids.get(setting) {
            Some(id) if !self.refused.contains(&setting) => id.clone(),
            _ => known.unwrap_or(setting).to_string(),
        }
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
        assert_eq!(l.id("mythos"), "claude-mythos-7", "a line this rCAD doesn't know");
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

    #[test]
    fn the_choices_are_the_accounts_models() {
        let yes = json!({"supported": true});
        let m = |id: &str, name: &str, line: &str, at: &str, adaptive: bool, max: bool| {
            json!({"id": id, "display_name": name, "line": line, "created_at": at, "lifecycle": "active", "capabilities": {
                "thinking": {"types": {"adaptive": {"supported": adaptive}}},
                "effort": {"low": yes, "medium": yes, "high": yes, "xhigh": yes, "max": {"supported": max}}}})
        };
        let list = json!({"data": [
            m("claude-nova-1", "Claude Nova 1", "nova", "2027-03-01", true, false),
            m("claude-opus-5-5", "Claude Opus 5.5", "opus", "2026-09-21", true, true),
            m("claude-opus-5-6", "Claude Opus 5.6", "opus", "2026-12-21", true, true),
            m("claude-haiku-4-5", "Claude Haiku 4.5", "haiku", "2025-10-01", false, true),
        ]});
        let c = api_choices(&list);
        let got: Vec<_> = c.iter().map(|c| (c.setting.as_str(), c.name.as_str(), c.older)).collect();
        // one without adaptive thinking can't take rCAD's requests
        assert_eq!(got, [("nova", "Claude Nova 1", false), ("opus", "Claude Opus 5.6", false), ("claude-opus-5-5", "Claude Opus 5.5", true)]);
        assert_eq!(c[0].efforts, ["low", "medium", "high", "xhigh"]);

        let reply = json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-6", "displayName": "Default (recommended)"},
            {"value": "opus", "resolvedModel": "claude-opus-5-6", "displayName": "Opus 5.6", "supportedEffortLevels": ["low", "high"]},
            {"value": "claude-opus-5-5", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            {"value": "fable", "resolvedModel": "claude-fable-5-2", "displayName": "Fable 5.2"},
        ]});
        let c = claude_code_choices(&reply);
        let got: Vec<_> = c.iter().map(|c| (c.setting.as_str(), c.name.as_str(), c.older)).collect();
        assert_eq!(got, [("opus", "Claude Opus 5.6", false), ("fable", "Claude Fable 5.2", false), ("claude-opus-5-5", "Claude Opus 5.5", true)]);
        assert_eq!(c[0].efforts, ["low", "high"]);
    }

    #[test]
    #[ignore = "runs the installed Claude Code"]
    fn claude_code_lists_its_models() {
        let c = super::super::available_models(&super::super::Settings { auth: super::super::Auth::ClaudeCode, ..Default::default() }).unwrap();
        for m in &c {
            println!("{m:?}");
        }
        assert!(c.iter().any(|m| m.setting == "opus" && !m.older));
    }
}
