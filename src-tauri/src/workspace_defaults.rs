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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspaceEntry>,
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
        assert!(read(&path).workspaces.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
