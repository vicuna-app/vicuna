//! Per-workspace MCP/skill defaults (`~/vicuna/config/workspace-defaults.json`).
//!
//! "Set workspace default" in the MCP and Skills dialogs saves the current
//! switches for one workspace folder only. New Work sessions in that folder
//! snapshot the global default overlaid with the workspace's entry; sessions
//! elsewhere (and "No workspace" sessions) keep the global default.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<HashMap<String, bool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<BTreeMap<String, bool>>,
    /// Sparse cross-session permissions (only values that differ from the
    /// built-in defaults: read on, message off, remote off, 5 report hops).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspaceEntry>,
    /// Global permission defaults ("Set default" in the Permissions dialog).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permissions: Option<serde_json::Map<String, serde_json::Value>>,
}

static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn config_path() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("VICUNA_WORKSPACE_DEFAULTS") {
        return Ok(PathBuf::from(p));
    }
    let home = crate::opencode::home_dir().ok_or("cannot locate home directory")?;
    Ok(home.join("vicuna").join("config").join("workspace-defaults.json"))
}

/// Key a workspace path: trimmed, trailing separators dropped (never the root).
pub(crate) fn key(workspace: &str) -> Option<String> {
    let t = workspace.trim();
    let k = t.trim_end_matches(['/', '\\']);
    if k.is_empty() || k == "~" || is_scratch(k) {
        return None;
    }
    Some(k.to_string())
}

/// "No workspace" sessions run in `~/vicuna/scratch/<id>`: no defaults there.
fn is_scratch(k: &str) -> bool {
    let norm = k.replace('\\', "/");
    norm.rsplit_once('/').is_some_and(|(parent, _)| parent.ends_with("/vicuna/scratch"))
}

fn read(path: &Path) -> Config {
    std::fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

fn write(path: &Path, cfg: &Config) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create config dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let temp = path.with_extension(format!("{:016x}.tmp", u64::from_ne_bytes(nonce)));
    let go = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        writeln!(f, "{body}")?;
        drop(f);
        std::fs::rename(&temp, path)
    };
    go().map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("cannot write workspace defaults: {e}")
    })
}

pub(crate) fn get_in(path: &Path, workspace: Option<&str>) -> WorkspaceEntry {
    workspace.and_then(key).and_then(|k| read(path).workspaces.remove(&k)).unwrap_or_default()
}

pub(crate) fn get(workspace: Option<&str>) -> WorkspaceEntry {
    config_path().map(|p| get_in(&p, workspace)).unwrap_or_default()
}

pub(crate) fn update_in(path: &Path, workspace: &str, f: impl FnOnce(&mut WorkspaceEntry)) -> Result<WorkspaceEntry, String> {
    let k = key(workspace).ok_or("Pick a workspace folder first: a \"No workspace\" session has no workspace default.")?;
    let _w = WRITE.lock().map_err(|e| e.to_string())?;
    let mut cfg = read(path);
    let entry = cfg.workspaces.entry(k.clone()).or_default();
    f(entry);
    let out = entry.clone();
    if out == WorkspaceEntry::default() {
        cfg.workspaces.remove(&k);
    }
    write(path, &cfg)?;
    Ok(out)
}

pub(crate) fn set_mcp(workspace: &str, enabled: Option<HashMap<String, bool>>) -> Result<WorkspaceEntry, String> {
    update_in(&config_path()?, workspace, |e| e.mcp = enabled.map(|m| m.into_iter().filter(|(id, _)| !crate::mcp::is_fixed(id)).collect()))
}

pub(crate) fn set_skills(workspace: &str, enabled: Option<BTreeMap<String, bool>>) -> Result<WorkspaceEntry, String> {
    update_in(&config_path()?, workspace, |e| e.skills = enabled)
}

/// Keep only valid permission keys whose value differs from the built-in
/// default. `message` is never stored as `false`: a session made lead later
/// must keep its implicit messaging right.
pub(crate) fn sanitize_permissions(raw: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    if let Some(b) = raw.get("read").and_then(serde_json::Value::as_bool).filter(|b| !b) {
        out.insert("read".into(), b.into());
    }
    for k in ["message", "remote"] {
        if let Some(b) = raw.get(k).and_then(serde_json::Value::as_bool).filter(|b| *b) {
            out.insert(k.into(), b.into());
        }
    }
    let off: serde_json::Map<String, serde_json::Value> = raw.get("servers").and_then(serde_json::Value::as_object).into_iter().flatten()
        .filter(|(k, v)| v.as_bool() == Some(false) && !k.is_empty() && k.len() <= 128)
        .map(|(k, _)| (k.clone(), false.into())).collect();
    if !off.is_empty() {
        out.insert("servers".into(), off.into());
    }
    if let Some(n) = raw.get("reportHops").and_then(serde_json::Value::as_u64) {
        let n = n.min(crate::vicuna_mcp::MAX_REPORT_HOPS as u64);
        if n != crate::vicuna_mcp::DEFAULT_REPORT_HOPS as u64 {
            out.insert("reportHops".into(), n.into());
        }
    }
    out
}

pub(crate) fn global_permissions_in(path: &Path) -> serde_json::Map<String, serde_json::Value> {
    read(path).permissions.unwrap_or_default()
}

pub(crate) fn global_permissions() -> serde_json::Map<String, serde_json::Value> {
    config_path().map(|p| global_permissions_in(&p)).unwrap_or_default()
}

pub(crate) fn set_global_permissions_in(path: &Path, raw: &serde_json::Value) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let clean = sanitize_permissions(raw);
    let _w = WRITE.lock().map_err(|e| e.to_string())?;
    let mut cfg = read(path);
    cfg.permissions = (!clean.is_empty()).then(|| clean.clone());
    write(path, &cfg)?;
    Ok(clean)
}

pub(crate) fn set_global_permissions(raw: &serde_json::Value) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    set_global_permissions_in(&config_path()?, raw)
}

pub(crate) fn set_permissions(workspace: &str, raw: Option<&serde_json::Value>) -> Result<WorkspaceEntry, String> {
    update_in(&config_path()?, workspace, |e| e.permissions = raw.map(sanitize_permissions))
}

/// Permissions a new Work session starts with: global defaults overlaid
/// with the workspace's saved values (sparse; empty = built-in behavior).
pub(crate) fn permission_defaults_in(path: &Path, workspace: Option<&str>) -> serde_json::Map<String, serde_json::Value> {
    let mut map = global_permissions_in(path);
    if let Some(ws) = get_in(path, workspace).permissions {
        // a workspace entry is a full snapshot: drop global keys it reset
        map.retain(|k, _| !["read", "message", "remote", "reportHops", "servers"].contains(&k.as_str()));
        map.extend(ws);
    }
    map
}

pub(crate) fn permission_defaults(workspace: Option<&str>) -> serde_json::Map<String, serde_json::Value> {
    config_path().map(|p| permission_defaults_in(&p, workspace)).unwrap_or_default()
}

/// Global MCP defaults overlaid with the workspace's saved switches.
pub(crate) fn mcp_defaults(workspace: Option<&str>) -> crate::mcp::EnabledMap {
    let mut map = crate::mcp::defaults();
    if let Some(ws) = get(workspace).mcp {
        for (id, on) in ws {
            if let Some(v) = map.get_mut(&id) {
                *v = on;
            }
        }
    }
    map
}

/// Global skill defaults overlaid with the workspace's saved switches.
pub(crate) fn skill_defaults(workspace: Option<&str>) -> crate::skills::EnabledMap {
    let mut map = crate::skills::defaults();
    if let Some(ws) = get(workspace).skills {
        map.extend(ws);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_keyed_per_workspace_and_cleared_when_empty() {
        let dir = std::env::temp_dir().join(format!("vicuna-wsdef-{}", std::process::id()));
        let path = dir.join("workspace-defaults.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(update_in(&path, "  ", |_| {}).is_err());
        assert!(update_in(&path, "/home/u/vicuna/scratch/abc", |_| {}).is_err());
        update_in(&path, "/w/a/", |e| e.skills = Some(BTreeMap::from([("x".into(), false)]))).unwrap();
        update_in(&path, "/w/a", |e| e.mcp = Some(HashMap::from([("m".into(), true)]))).unwrap();
        let a = get_in(&path, Some("/w/a"));
        assert_eq!(a.skills.unwrap()["x"], false);
        assert!(a.mcp.unwrap()["m"]);
        assert_eq!(get_in(&path, Some("/w/b")), WorkspaceEntry::default());
        assert_eq!(get_in(&path, None), WorkspaceEntry::default());
        update_in(&path, "/w/a", |e| *e = WorkspaceEntry::default()).unwrap();
        // permissions: sparse vs built-ins, workspace snapshot wins over global
        let g = set_global_permissions_in(&path, &serde_json::json!({"read": true, "message": false, "remote": true, "reportHops": 5})).unwrap();
        assert_eq!(serde_json::Value::Object(g), serde_json::json!({"remote": true}));
        assert_eq!(serde_json::Value::Object(permission_defaults_in(&path, Some("/w/b"))), serde_json::json!({"remote": true}));
        update_in(&path, "/w/b", |e| e.permissions = Some(sanitize_permissions(&serde_json::json!({"read": false, "remote": false, "reportHops": 99})))).unwrap();
        assert_eq!(serde_json::Value::Object(permission_defaults_in(&path, Some("/w/b/"))), serde_json::json!({"read": false, "reportHops": 50}));
        // per-server switches: only `false` entries are kept
        let g = sanitize_permissions(&serde_json::json!({"servers": {"a": false, "b": true, "c": "x"}}));
        assert_eq!(serde_json::Value::Object(g), serde_json::json!({"servers": {"a": false}}));
        assert!(sanitize_permissions(&serde_json::json!({"servers": {"b": true}})).is_empty());
        set_global_permissions_in(&path, &serde_json::json!({})).unwrap();
        update_in(&path, "/w/b", |e| e.permissions = None).unwrap();
        assert!(read(&path).workspaces.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
