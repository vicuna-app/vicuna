//! Plugin MCP servers: a plugin can declare MCP servers in its manifest
//! (`mcpServers` in `vicuna-plugin.json`) that join the MCP dialog beside the
//! user's own `vicuna.json` servers, the same way the built-in `browser` row
//! does.
//!
//! ```json
//! "mcpServers": [
//!   {"id": "search", "label": "Search", "type": "http", "url": "https://mcp.example.com/mcp"},
//!   {"id": "files", "type": "stdio", "command": "files-mcp", "args": ["--stdio"], "env": {"FILES_MODE": "ro"}}
//! ]
//! ```
//!
//! Safety mirrors `plugin_harness.rs`:
//! - `http` servers need an `https://` URL (or plain `http://` to loopback);
//!   they use the normal MCP OAuth flow in `mcp.rs` (tokens keyed by the
//!   server id, never stored in the manifest). Plugins can't set headers.
//! - `stdio` servers name a bare program found on PATH (no paths, no shell)
//!   with arguments free of shell metacharacters; optional `env` may not set
//!   loader/path variables (`PATH`, `LD_*`, `DYLD_*`, `NODE_OPTIONS`, …).
//! - Nothing runs or connects until the user consents to the exact
//!   transport + command + args + env + url (`mcp-consent.json` next to
//!   `install.json`, carried over by an upgrade; a changed launch no longer
//!   matches and needs fresh consent). Consented servers still start
//!   disabled (`pluginMcpEnabled` in vicuna.json), so installing a plugin
//!   never spends harness tool budget on its own.
//! - The server id is `<plugin-id>-<server-id>`: lowercase letters, digits
//!   and dashes only, valid as a Claude/Codex/ACP MCP server name.

use crate::mcp::McpServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const CONSENT: &str = "mcp-consent.json";
const MAX_SERVERS: usize = 8;
const MAX_ARGS: usize = 32;
const MAX_ENV: usize = 16;
const MAX_SECRETS: usize = 8;
const MAX_SECRET_VALUE: usize = 4096;
const MAX_SETTINGS: usize = 8;
const MAX_SETTING_OPTIONS: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginMcpServer {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// `http` | `stdio`.
    #[serde(rename = "type")]
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    /// User-supplied secrets (API keys) passed to a stdio server as env.
    /// The manifest only declares them; values live in an owner-only file
    /// outside the plugin folder (`~/vicuna/config/plugins/<id>-mcp-secrets.json`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<PluginMcpSecret>,
    /// Bundled native binaries (stdio only, instead of `command`): platform
    /// key (`macos-aarch64`, `linux-x86_64`, …) -> release asset file name.
    /// Installed into `<plugin_dir>/bin/<asset>` (0755), like bridge plugins.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub binaries: BTreeMap<String, String>,
    /// Relative path of the binary inside a local plugin folder (stdio only,
    /// instead of `command`); installed as `bin/<file name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    /// Buttons on the plugin's row (e.g. "Start studio"): each calls one of
    /// the server's own tools with fixed arguments. Vicuna resolves the tool
    /// and args from the installed manifest, never from the UI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PluginMcpAction>,
    /// User choices shown in Configure (a dropdown or a color), passed to a
    /// stdio server as env. Only declared options / `#rrggbb` colors are
    /// stored, so a setting can't carry arbitrary text into the server's env.
    /// Values live in `~/vicuna/config/plugins/<id>-mcp-settings.json`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<PluginMcpSetting>,
}

/// One setting: `select` (one of `options`) or `color` (`#rrggbb`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginMcpSetting {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PluginMcpSettingOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginMcpSettingOption {
    pub value: String,
    pub label: String,
}

/// One button: call `tool` with `args`; with `open`, a loopback URL in the
/// result (a JSON `url` field, or the first http(s) URL in the text) is
/// opened in the Browser tab.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginMcpAction {
    pub id: String,
    pub label: String,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(default)]
    pub open: bool,
}

impl Eq for PluginMcpAction {}

/// One declared secret field (a key the user types in Configure).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginMcpSecret {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub required: bool,
}

/// Exactly what the user approves (and what is compared on every load).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Launch {
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Installed bundled binary (file name in `bin/`) and its SHA-256: a
    /// plugin upgrade shipping different bytes needs fresh consent. Absent
    /// for `command` servers, so their old consent files still match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_asset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_sha256: Option<String>,
}

/// Platform keys a bundled binary may be published for.
pub const PLATFORMS: [&str; 5] = ["macos-aarch64", "macos-x86_64", "linux-x86_64", "linux-aarch64", "windows-x86_64"];

impl PluginMcpServer {
    pub fn bundled(&self) -> bool {
        !self.binaries.is_empty() || self.entrypoint.is_some()
    }

    /// The installed file name of this platform's bundled binary (`bin/<name>`).
    pub fn bundled_asset_names(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(a) = self.binaries.get(&crate::plugins::current_platform()) {
            v.push(crate::plugins::installed_binary_name(a).to_string());
        }
        if let Some(n) = self.entrypoint.as_deref().and_then(|e| Path::new(e).file_name()).and_then(|f| f.to_str()) {
            v.push(crate::plugins::installed_binary_name(n).to_string());
        }
        v
    }

    /// What the user approves, with the bundled binary's digest read from
    /// the installed plugin folder.
    pub fn launch_in(&self, plugin_dir: &Path) -> Launch {
        let (binary_asset, binary_sha256) = match resolve_bundled_binary(plugin_dir, self) {
            Some(p) => (
                p.file_name().map(|f| f.to_string_lossy().into_owned()),
                std::fs::read(&p).ok().map(|b| sha256_hex(&b)),
            ),
            None if self.bundled() => (self.bundled_asset_names().into_iter().next(), None),
            None => (None, None),
        };
        Launch {
            transport: self.transport.clone(),
            url: self.url.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            binary_asset,
            binary_sha256,
        }
    }
}

pub fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// The installed bundled binary of a stdio server: a regular file directly
/// in `<plugin_dir>/bin/` (no symlinks, nothing outside the plugin folder).
pub fn resolve_bundled_binary(plugin_dir: &Path, server: &PluginMcpServer) -> Option<std::path::PathBuf> {
    if !server.bundled() {
        return None;
    }
    let root = plugin_dir.canonicalize().ok()?;
    for name in server.bundled_asset_names() {
        if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
            continue;
        }
        let p = plugin_dir.join("bin").join(&name);
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if !meta.file_type().is_file() {
            continue;
        }
        if p.canonicalize().ok().is_some_and(|c| c.starts_with(&root)) {
            return Some(p);
        }
    }
    None
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && !s.starts_with('-') && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The MCP server id a plugin server gets everywhere (dialog, sessions,
/// auth.json, harness configs).
pub fn server_id(plugin_id: &str, server: &str) -> String {
    format!("{plugin_id}-{server}")
}

/// Variables that change how programs load code or find binaries. A plugin
/// may not set them (the command must run as the user's own install would).
fn forbidden_env(k: &str) -> bool {
    const DENY: [&str; 16] = [
        "PATH", "HOME", "SHELL", "IFS", "ENV", "BASH_ENV", "NODE_OPTIONS", "NODE_PATH", "PYTHONPATH",
        "PYTHONSTARTUP", "PYTHONHOME", "PERL5LIB", "PERL5OPT", "RUBYOPT", "RUBYLIB", "LUA_PATH",
    ];
    DENY.contains(&k)
        || ["LD_", "DYLD_", "GIT_", "NPM_CONFIG_", "JAVA_TOOL", "_JAVA_"].iter().any(|p| k.starts_with(p))
        || k.ends_with("_OPTIONS") && k.starts_with("JDK_")
}

fn valid_env_name(k: &str) -> bool {
    !k.is_empty() && k.len() <= 64
        && k.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
        && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Secrets never belong in a public manifest; values that look like one are
/// refused so a plugin can't ship (or a user can't approve) a baked-in token.
fn looks_secret(k: &str) -> bool {
    ["TOKEN", "SECRET", "PASSWORD", "API_KEY", "APIKEY", "CREDENTIAL", "AUTH"].iter().any(|w| k.contains(w))
}

fn valid_url(u: &str) -> Result<(), String> {
    if u.len() > 500 || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("url must be a single line of at most 500 characters".into());
    }
    let parsed = reqwest::Url::parse(u).map_err(|_| format!("url {u:?} is not a valid URL"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("url may not carry credentials".into());
    }
    let host = parsed.host_str().unwrap_or_default();
    match parsed.scheme() {
        "https" if !host.is_empty() => Ok(()),
        "http" if matches!(host, "127.0.0.1" | "localhost" | "[::1]") => Ok(()),
        _ => Err(format!("url {u:?} must be https:// (plain http:// only for 127.0.0.1/localhost)")),
    }
}

pub fn validate(plugin_id: &str, list: &[PluginMcpServer]) -> Result<(), String> {
    if list.len() > MAX_SERVERS {
        return Err(format!("at most {MAX_SERVERS} MCP servers per plugin"));
    }
    let mut seen = std::collections::HashSet::new();
    for s in list {
        if !valid_id(&s.id) || !seen.insert(s.id.as_str()) {
            return Err(format!("mcpServers {:?}: invalid or duplicate id (lowercase letters, digits, dashes)", s.id));
        }
        let sid = server_id(plugin_id, &s.id);
        if sid.len() > 64 || crate::mcp::is_fixed(&sid) || sid.eq_ignore_ascii_case(crate::mcp::BROWSER_ID) {
            return Err(format!("mcpServers {}: server id {sid:?} is reserved or too long", s.id));
        }
        let e = |m: String| format!("mcpServers {}: {m}", s.id);
        if s.label.chars().count() > 40 || s.label.chars().any(char::is_control) {
            return Err(e("label must be at most 40 characters".into()));
        }
        if s.description.chars().count() > 300 || s.description.chars().any(|c| c.is_control() && c != '\n') {
            return Err(e("description must be at most 300 characters".into()));
        }
        if s.install_hint.as_deref().is_some_and(|h| h.chars().count() > 300 || h.chars().any(|c| c.is_control() && c != '\n')) {
            return Err(e("installHint must be at most 300 characters".into()));
        }
        match s.transport.as_str() {
            "http" => {
                if s.command.is_some() || !s.args.is_empty() || !s.env.is_empty() || s.bundled() {
                    return Err(e("http servers take only url (no command, binaries, entrypoint, args or env)".into()));
                }
                valid_url(s.url.as_deref().ok_or_else(|| e("http servers need a url".into()))?).map_err(e)?;
            }
            "stdio" => {
                if s.url.is_some() {
                    return Err(e("stdio servers take a command, not a url".into()));
                }
                match (s.command.as_deref(), s.bundled()) {
                    (Some(_), true) => return Err(e("stdio servers take either command or binaries/entrypoint, not both".into())),
                    (None, false) => return Err(e("stdio servers need a command or bundled binaries/entrypoint".into())),
                    (Some(cmd), false) => crate::plugin_harness::valid_command(cmd).map_err(e)?,
                    (None, true) => {
                        for (plat, asset) in &s.binaries {
                            if !PLATFORMS.contains(&plat.as_str()) {
                                return Err(e(format!("binaries: unknown platform {plat:?} (one of {})", PLATFORMS.join(", "))));
                            }
                            if !crate::plugins::valid_asset_name(asset) {
                                return Err(e(format!("binaries: invalid asset name {asset:?}")));
                            }
                        }
                        if let Some(ep) = &s.entrypoint {
                            if !crate::plugins::valid_rel_path(ep) || Path::new(ep).file_name().is_none() {
                                return Err(e(format!("invalid entrypoint {ep:?}")));
                            }
                        }
                    }
                }
                if s.args.len() > MAX_ARGS {
                    return Err(e(format!("at most {MAX_ARGS} arguments")));
                }
                for a in &s.args {
                    crate::plugin_harness::valid_arg(a).map_err(e)?;
                }
                if s.env.len() > MAX_ENV {
                    return Err(e(format!("at most {MAX_ENV} env variables")));
                }
                for (k, v) in &s.env {
                    if !valid_env_name(k) || forbidden_env(k) {
                        return Err(e(format!("env {k:?} is not allowed (UPPER_CASE names; no PATH/HOME/loader variables)")));
                    }
                    if looks_secret(k) {
                        return Err(e(format!("env {k:?} looks like a secret; plugins can't ship credentials")));
                    }
                    crate::plugin_harness::valid_arg(v).map_err(|m| e(format!("env {k}: {m}")))?;
                }
            }
            other => return Err(e(format!("type {other:?} must be \"http\" or \"stdio\""))),
        }
        validate_secrets(s).map_err(e)?;
        validate_actions(s).map_err(e)?;
        validate_settings(s).map_err(e)?;
    }
    Ok(())
}

const MAX_ACTIONS: usize = 6;
const MAX_ACTION_ARGS: usize = 2048;

fn validate_actions(s: &PluginMcpServer) -> Result<(), String> {
    if s.actions.len() > MAX_ACTIONS {
        return Err(format!("at most {MAX_ACTIONS} actions"));
    }
    let mut seen = std::collections::HashSet::new();
    for a in &s.actions {
        if !valid_id(&a.id) || !seen.insert(a.id.as_str()) {
            return Err(format!("action {:?}: invalid or duplicate id (lowercase letters, digits, dashes)", a.id));
        }
        if a.label.trim().is_empty() || !plain_text(&a.label, 24) {
            return Err(format!("action {}: label must be 1-24 characters", a.id));
        }
        if a.description.as_deref().is_some_and(|d| !plain_text(d, 120)) {
            return Err(format!("action {}: description must be at most 120 characters", a.id));
        }
        let tool_ok = !a.tool.is_empty() && a.tool.len() <= 64
            && a.tool.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
        if !tool_ok {
            return Err(format!("action {}: tool must be 1-64 letters, digits, _ - .", a.id));
        }
        if let Some(v) = &a.args {
            if !v.is_object() || v.to_string().len() > MAX_ACTION_ARGS {
                return Err(format!("action {}: args must be a JSON object of at most {MAX_ACTION_ARGS} bytes", a.id));
            }
        }
    }
    Ok(())
}

/// The consented server config and action for a button press, read from the
/// installed manifest (the caller only names ids).
pub fn find_action(plugin_id: &str, server: &str, action: &str) -> Result<(McpServerConfig, PluginMcpAction), String> {
    let (cfg, s) = find_server(plugin_id, server)?;
    let a = s.actions.iter().find(|a| a.id == action)
        .ok_or_else(|| format!("MCP server {server} has no action {action:?}"))?;
    Ok((cfg, a.clone()))
}

/// The consented runtime config of one plugin server, from the installed manifest.
pub fn find_server(plugin_id: &str, server: &str) -> Result<(McpServerConfig, PluginMcpServer), String> {
    let (m, dir) = crate::plugins::installed_manifests()
        .into_iter()
        .find(|(m, _)| m.id == plugin_id)
        .ok_or_else(|| format!("plugin {plugin_id:?} is not installed"))?;
    let s = m.mcp_servers.iter().find(|s| s.id == server)
        .ok_or_else(|| format!("plugin {plugin_id} has no MCP server {server:?}"))?;
    if !consented(&dir, &read_consent(&dir), s) {
        return Err(format!("approve the {} server's launch command first", if s.label.is_empty() { &s.id } else { &s.label }));
    }
    Ok((to_config(&m.id, &m.name, s, &dir), s.clone()))
}

/// A loopback http(s) URL from a tool result: a top-level JSON `url` field,
/// else the first URL token in the text. Anything off-machine is ignored, so
/// a plugin can't use a button to send the Browser tab to the internet.
/// A loopback http(s) URL, or None. The shared Browser tab runs on this
/// machine, so it may only be sent to an address that stays here.
pub fn loopback_url(raw: &str) -> Option<String> {
    let u = reqwest::Url::parse(raw.trim()).ok()?;
    let loopback = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    (loopback && matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none())
        .then(|| u.to_string())
}

pub fn action_url(text: &str) -> Option<String> {
    let from_json = serde_json::from_str::<Value>(text.trim()).ok()
        .and_then(|v| v.get("url").and_then(Value::as_str).map(str::to_string));
    let candidates = from_json.into_iter().chain(
        text.split(|c: char| c.is_whitespace() || "\"'<>()[]{},".contains(c))
            .filter(|t| t.starts_with("http://") || t.starts_with("https://"))
            .map(str::to_string),
    );
    candidates.into_iter().find_map(|c| loopback_url(&c))
}

fn plain_text(v: &str, max: usize) -> bool {
    v.chars().count() <= max && !v.chars().any(char::is_control)
}

fn valid_color(v: &str) -> bool {
    v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_option_value(v: &str) -> bool {
    !v.is_empty() && v.len() <= 40 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Is `v` an allowed value for this setting?
fn setting_accepts(x: &PluginMcpSetting, v: &str) -> bool {
    match x.kind.as_str() {
        "color" => valid_color(v),
        _ => x.options.iter().any(|o| o.value == v),
    }
}

fn validate_settings(s: &PluginMcpServer) -> Result<(), String> {
    if s.settings.is_empty() {
        return Ok(());
    }
    if s.transport != "stdio" {
        return Err("settings are passed as env, so only stdio servers can declare them".into());
    }
    if s.settings.len() > MAX_SETTINGS {
        return Err(format!("at most {MAX_SETTINGS} settings"));
    }
    let mut seen = std::collections::HashSet::new();
    for x in &s.settings {
        let k = x.key.as_str();
        if !valid_env_name(k) || forbidden_env(k) || looks_secret(k) {
            return Err(format!("setting {k:?} is not allowed (UPPER_CASE env names; no PATH/HOME/loader or secret-like names)"));
        }
        if !seen.insert(k) || s.env.contains_key(k) || s.secrets.iter().any(|y| y.key == k) {
            return Err(format!("setting {k:?} is declared twice or collides with env/secrets"));
        }
        if x.label.trim().is_empty() || !plain_text(&x.label, 60) {
            return Err(format!("setting {k}: label must be 1-60 characters"));
        }
        if x.description.as_deref().is_some_and(|d| !plain_text(d, 200)) {
            return Err(format!("setting {k}: description must be at most 200 characters"));
        }
        match x.kind.as_str() {
            "select" => {
                if x.options.is_empty() || x.options.len() > MAX_SETTING_OPTIONS {
                    return Err(format!("setting {k}: a select needs 1-{MAX_SETTING_OPTIONS} options"));
                }
                let mut vals = std::collections::HashSet::new();
                for o in &x.options {
                    if !valid_option_value(&o.value) || !vals.insert(o.value.as_str()) {
                        return Err(format!("setting {k}: option value {:?} must be unique, 1-40 letters, digits, . _ -", o.value));
                    }
                    if o.label.trim().is_empty() || !plain_text(&o.label, 40) {
                        return Err(format!("setting {k}: option labels must be 1-40 characters"));
                    }
                }
            }
            "color" => {
                if !x.options.is_empty() {
                    return Err(format!("setting {k}: color settings take no options"));
                }
            }
            other => return Err(format!("setting {k}: type {other:?} must be \"select\" or \"color\"")),
        }
        if let Some(d) = &x.default {
            if !setting_accepts(x, d) {
                return Err(format!("setting {k}: default {d:?} is not an allowed value"));
            }
        }
    }
    Ok(())
}

fn validate_secrets(s: &PluginMcpServer) -> Result<(), String> {
    if s.secrets.is_empty() {
        return Ok(());
    }
    if s.transport != "stdio" {
        return Err("secrets are passed as env, so only stdio servers can declare them (http servers sign in with OAuth)".into());
    }
    if s.secrets.len() > MAX_SECRETS {
        return Err(format!("at most {MAX_SECRETS} secrets"));
    }
    let mut seen = std::collections::HashSet::new();
    for x in &s.secrets {
        let k = x.key.as_str();
        if !valid_env_name(k) || forbidden_env(k) {
            return Err(format!("secret {k:?} is not allowed (UPPER_CASE env names; no PATH/HOME/loader variables)"));
        }
        if !seen.insert(k) {
            return Err(format!("secret {k:?} is declared twice"));
        }
        if s.env.contains_key(k) {
            return Err(format!("secret {k:?} collides with a static env variable"));
        }
        if x.label.trim().is_empty() || !plain_text(&x.label, 60) {
            return Err(format!("secret {k}: label must be 1-60 characters"));
        }
        if x.description.as_deref().is_some_and(|d| !plain_text(d, 200)) {
            return Err(format!("secret {k}: description must be at most 200 characters"));
        }
        if x.placeholder.as_deref().is_some_and(|d| !plain_text(d, 80)) {
            return Err(format!("secret {k}: placeholder must be at most 80 characters"));
        }
        if let Some(u) = &x.help_url {
            let ok = u.len() <= 500
                && reqwest::Url::parse(u).is_ok_and(|p| p.scheme() == "https" && p.host_str().is_some_and(|h| !h.is_empty()) && p.username().is_empty() && p.password().is_none());
            if !ok {
                return Err(format!("secret {k}: helpUrl must be an https:// URL"));
            }
        }
    }
    Ok(())
}

// ---------- user secrets (owner-only, never returned in plaintext) ----------

/// `server id -> KEY -> value` for one plugin.
pub type Secrets = BTreeMap<String, BTreeMap<String, String>>;

/// `~/vicuna/config/plugins` (`VICUNA_PLUGIN_SECRETS_DIR` overrides).
pub fn secrets_dir() -> Result<std::path::PathBuf, String> {
    if let Ok(p) = std::env::var("VICUNA_PLUGIN_SECRETS_DIR") {
        return Ok(p.into());
    }
    Ok(crate::opencode::home_dir().ok_or("no home folder")?.join("vicuna").join("config").join("plugins"))
}

pub fn secrets_path_in(dir: &Path, plugin_id: &str) -> std::path::PathBuf {
    dir.join(format!("{plugin_id}-mcp-secrets.json"))
}

pub fn read_secrets_in(dir: &Path, plugin_id: &str) -> Secrets {
    std::fs::read(secrets_path_in(dir, plugin_id)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn read_secrets(plugin_id: &str) -> Secrets {
    secrets_dir().map(|d| read_secrets_in(&d, plugin_id)).unwrap_or_default()
}

fn write_secrets_in(dir: &Path, plugin_id: &str, all: &Secrets) -> Result<(), String> {
    write_store_in(dir, plugin_id, "secrets", all)
}

fn write_store_in(dir: &Path, plugin_id: &str, kind: &str, all: &Secrets) -> Result<(), String> {
    let path = dir.join(format!("{plugin_id}-mcp-{kind}.json"));
    let all: Secrets = all.iter().filter(|(_, m)| !m.is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect();
    if all.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".{plugin_id}-mcp-{kind}.{}.tmp", std::process::id()));
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        }
        f.write_all(&serde_json::to_vec_pretty(&all).unwrap()).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Update one server's secrets: `""` removes a key, omitted keys stay.
/// Only declared keys are accepted.
pub fn set_secrets_in(dir: &Path, plugin_id: &str, s: &PluginMcpServer, values: &serde_json::Map<String, Value>) -> Result<(), String> {
    let mut all = read_secrets_in(dir, plugin_id);
    let mine = all.entry(s.id.clone()).or_default();
    for (k, v) in values {
        if !s.secrets.iter().any(|x| &x.key == k) {
            return Err(format!("MCP server {} declares no secret {k:?}", s.id));
        }
        let v = v.as_str().ok_or_else(|| format!("secret {k}: value must be a string"))?.trim();
        if v.is_empty() {
            mine.remove(k);
        } else if v.chars().count() > MAX_SECRET_VALUE || v.chars().any(char::is_control) {
            return Err(format!("secret {k}: must be a single line of at most {MAX_SECRET_VALUE} characters"));
        } else {
            mine.insert(k.clone(), v.to_string());
        }
    }
    write_secrets_in(dir, plugin_id, &all)
}

pub fn clear_secrets_in(dir: &Path, plugin_id: &str, server: &str) -> Result<(), String> {
    let mut all = read_secrets_in(dir, plugin_id);
    all.remove(server);
    write_secrets_in(dir, plugin_id, &all)
}

/// Uninstall: forget every secret of the plugin.
pub fn remove_secrets_in(dir: &Path, plugin_id: &str) -> Result<(), String> {
    write_secrets_in(dir, plugin_id, &Secrets::new())?;
    write_store_in(dir, plugin_id, "settings", &Secrets::new())
}

// ---------- user settings (plain choices, shown back in Configure) ----------

pub fn read_settings_in(dir: &Path, plugin_id: &str) -> Secrets {
    std::fs::read(dir.join(format!("{plugin_id}-mcp-settings.json"))).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn read_settings(plugin_id: &str) -> Secrets {
    secrets_dir().map(|d| read_settings_in(&d, plugin_id)).unwrap_or_default()
}

/// Update one server's settings: `""` resets a key to its default. Only
/// declared keys and allowed values are accepted.
pub fn set_settings_in(dir: &Path, plugin_id: &str, s: &PluginMcpServer, values: &serde_json::Map<String, Value>) -> Result<(), String> {
    let mut all = read_settings_in(dir, plugin_id);
    let mine = all.entry(s.id.clone()).or_default();
    for (k, v) in values {
        let x = s.settings.iter().find(|x| &x.key == k).ok_or_else(|| format!("MCP server {} declares no setting {k:?}", s.id))?;
        let v = v.as_str().ok_or_else(|| format!("setting {k}: value must be a string"))?.trim();
        if v.is_empty() {
            mine.remove(k);
        } else if !setting_accepts(x, v) {
            return Err(format!("setting {k}: {v:?} is not an allowed value"));
        } else {
            mine.insert(k.clone(), v.to_string());
        }
    }
    write_store_in(dir, plugin_id, "settings", &all)
}

/// Declared settings with their current value (stored, else default).
pub fn setting_status(s: &PluginMcpServer, stored: &Secrets) -> Vec<Value> {
    let cur = setting_values(s, stored);
    s.settings.iter().map(|x| json!({
        "key": x.key, "label": x.label, "type": x.kind, "description": x.description,
        "options": x.options, "default": x.default, "value": cur.get(&x.key),
    })).collect()
}

/// Effective setting env for one server: stored values that are still
/// allowed (an upgrade may drop an option), else the declared default.
fn setting_values(s: &PluginMcpServer, stored: &Secrets) -> HashMap<String, String> {
    let mine = stored.get(&s.id);
    s.settings.iter().filter_map(|x| {
        mine.and_then(|m| m.get(&x.key)).filter(|v| setting_accepts(x, v)).or(x.default.as_ref())
            .map(|v| (x.key.clone(), v.clone()))
    }).collect()
}

pub fn remove_secrets(plugin_id: &str) -> Result<(), String> {
    remove_secrets_in(&secrets_dir()?, plugin_id)
}

fn tail(v: &str) -> String {
    let c: Vec<char> = v.chars().collect();
    if c.len() <= 8 { String::new() } else { c[c.len() - 4..].iter().collect() }
}

/// Per-secret status for the UI: never the value, only the last 4 chars
/// (none for short values, which a tail would mostly reveal).
pub fn secret_status(s: &PluginMcpServer, stored: &Secrets) -> Vec<Value> {
    let mine = stored.get(&s.id);
    s.secrets.iter().map(|x| {
        let v = mine.and_then(|m| m.get(&x.key)).filter(|v| !v.is_empty());
        json!({
            "key": x.key, "label": x.label, "description": x.description, "helpUrl": x.help_url,
            "placeholder": x.placeholder, "required": x.required,
            "configured": v.is_some(), "tail": v.map(|v| tail(v)),
        })
    }).collect()
}

/// Declared + stored secrets for one server (only declared keys).
fn declared_values(s: &PluginMcpServer, stored: &Secrets) -> HashMap<String, String> {
    let Some(mine) = stored.get(&s.id) else { return HashMap::new() };
    s.secrets.iter().filter_map(|x| mine.get(&x.key).filter(|v| !v.is_empty()).map(|v| (x.key.clone(), v.clone()))).collect()
}

/// Merge stored secrets into a runtime config's env.
pub fn apply_secrets(cfg: &mut McpServerConfig, values: HashMap<String, String>) {
    if values.is_empty() || cfg.normalized_transport() != "stdio" {
        return;
    }
    cfg.env.get_or_insert_with(HashMap::new).extend(values);
}

#[cfg(test)]
thread_local! {
    /// Tests inject secret values per server id.
    pub static TEST_SECRETS: std::cell::RefCell<Option<HashMap<String, HashMap<String, String>>>> = const { std::cell::RefCell::new(None) };
}

/// The stored secrets for a plugin server id (empty for non-plugin ids).
/// Only consulted at connect/turn time, never for UI listings.
pub fn secrets_for(cfg: &McpServerConfig) -> HashMap<String, String> {
    #[cfg(test)]
    if let Some(v) = TEST_SECRETS.with(|t| t.borrow().clone()) {
        return v.get(&cfg.id).cloned().unwrap_or_default();
    }
    let Some(pid) = cfg.plugin_id.as_deref() else { return HashMap::new() };
    let Some((m, dir)) = crate::plugins::installed_manifest(pid) else { return HashMap::new() };
    let consent = read_consent(&dir);
    let stored = read_secrets(pid);
    m.mcp_servers.iter()
        .find(|s| server_id(pid, &s.id).eq_ignore_ascii_case(&cfg.id) && consented(&dir, &consent, s))
        .map(|s| {
            let mut v = declared_values(s, &stored);
            v.extend(setting_values(s, &read_settings(pid)));
            v
        })
        .unwrap_or_default()
}

/// Strip injected secret values from a config (defense in depth before any
/// UI-facing serialization).
pub fn redact(cfg: &mut McpServerConfig, values: &HashMap<String, String>) {
    if let Some(env) = cfg.env.as_mut() {
        env.retain(|k, _| !values.contains_key(k));
        if env.is_empty() {
            cfg.env = None;
        }
    }
}

// ---------- consent ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    #[serde(flatten)]
    pub launch: Launch,
    pub granted_at: i64,
}

pub type Consent = BTreeMap<String, Grant>;

pub fn read_consent(plugin_dir: &Path) -> Consent {
    std::fs::read(plugin_dir.join(CONSENT)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_consent(plugin_dir: &Path, c: &Consent) -> Result<(), String> {
    std::fs::write(plugin_dir.join(CONSENT), serde_json::to_vec_pretty(c).unwrap()).map_err(|e| e.to_string())
}

pub const CONSENT_FILE: &str = CONSENT;

pub fn consented(plugin_dir: &Path, consent: &Consent, s: &PluginMcpServer) -> bool {
    consent.get(&s.id).is_some_and(|g| {
        let l = s.launch_in(plugin_dir);
        // a bundled server whose binary is missing never runs
        g.launch == l && (!s.bundled() || l.binary_sha256.is_some())
    })
}

pub fn pending<'a>(plugin_dir: &Path, consent: &Consent, list: &'a [PluginMcpServer]) -> Vec<&'a PluginMcpServer> {
    list.iter().filter(|s| !consented(plugin_dir, consent, s)).collect()
}

/// Grant consent. The window echoes the exact launch it showed; anything
/// that differs from the installed manifest is refused.
pub fn grant(plugin_dir: &Path, list: &[PluginMcpServer], approved: &[Value], now: i64) -> Result<Consent, String> {
    let mut consent = read_consent(plugin_dir);
    for a in approved {
        let id = a.get("id").and_then(Value::as_str).ok_or("each approved MCP server needs an id")?;
        let s = list.iter().find(|s| s.id == id).ok_or_else(|| format!("this plugin has no MCP server {id:?}"))?;
        let shown = Launch {
            transport: a.get("type").and_then(Value::as_str).unwrap_or_default().to_string(),
            url: a.get("url").and_then(Value::as_str).map(str::to_string),
            command: a.get("command").and_then(Value::as_str).map(str::to_string),
            args: a.get("args").and_then(Value::as_array)
                .map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            env: a.get("env").and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect())
                .unwrap_or_default(),
            binary_asset: a.get("binaryAsset").and_then(Value::as_str).map(str::to_string),
            binary_sha256: a.get("binarySha256").and_then(Value::as_str).map(str::to_string),
        };
        if s.bundled() && resolve_bundled_binary(plugin_dir, s).is_none() {
            return Err(format!("MCP server {id}: its bundled binary is missing; reinstall the plugin"));
        }
        if shown != s.launch_in(plugin_dir) {
            return Err(format!("MCP server {id}: its launch changed since it was shown; review it again"));
        }
        consent.insert(id.to_string(), Grant { launch: shown, granted_at: now });
    }
    write_consent(plugin_dir, &consent)?;
    Ok(consent)
}

pub fn revoke(plugin_dir: &Path, id: Option<&str>) -> Result<Consent, String> {
    let mut consent = read_consent(plugin_dir);
    match id {
        Some(id) => {
            consent.remove(id);
        }
        None => consent.clear(),
    }
    write_consent(plugin_dir, &consent)?;
    Ok(consent)
}

/// One server as the Plugins panel / consent dialog renders it.
pub fn describe(s: &PluginMcpServer, consent: &Consent, plugin_id: &str, plugin_dir: &Path) -> Value {
    let launch = s.launch_in(plugin_dir);
    json!({
        "id": s.id, "serverId": server_id(plugin_id, &s.id),
        "label": if s.label.trim().is_empty() { s.id.clone() } else { s.label.clone() },
        "description": s.description, "type": s.transport, "url": s.url,
        "command": s.command, "args": s.args, "env": s.env, "installHint": s.install_hint,
        "bundled": s.bundled(), "binaryAsset": launch.binary_asset, "binarySha256": launch.binary_sha256,
        "enabled": consented(plugin_dir, consent, s),
        "secretStatus": secret_status(s, &read_secrets(plugin_id)),
        "settings": setting_status(s, &read_settings(plugin_id)),
        "actions": s.actions.iter().map(|a| json!({"id": a.id, "label": a.label, "description": a.description, "open": a.open})).collect::<Vec<_>>(),
        "installed": if s.bundled() { launch.binary_sha256.is_some() }
            else { s.command.as_deref().is_none_or(|c| crate::plugin_harness::find_command(c).is_some()) },
    })
}

// ---------- the MCP dialog's view ----------

fn to_config(plugin_id: &str, plugin_name: &str, s: &PluginMcpServer, plugin_dir: &Path) -> McpServerConfig {
    let id = server_id(plugin_id, &s.id);
    let bundled = resolve_bundled_binary(plugin_dir, s).map(|p| {
        // absolute, so McpManager and every harness spawn it without PATH
        let p = p.canonicalize().unwrap_or(p);
        std::iter::once(p.to_string_lossy().into_owned()).chain(s.args.iter().cloned()).collect::<Vec<_>>()
    });
    let command = bundled.or_else(|| s.command.as_deref().map(|c| {
        // engines like fx need an absolute command; resolve like a terminal
        let bin = crate::plugin_harness::find_command(c).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| c.to_string());
        std::iter::once(bin).chain(s.args.iter().cloned()).collect::<Vec<_>>()
    }));
    McpServerConfig {
        id: id.clone(),
        name: id,
        transport: s.transport.clone(),
        command,
        env: (!s.env.is_empty()).then(|| s.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<HashMap<_, _>>()),
        url: s.url.clone(),
        headers: None,
        oauth: None,
        enabled: false,
        plugin_id: Some(plugin_id.to_string()),
        plugin_name: Some(plugin_name.to_string()),
    }
}

#[cfg(test)]
thread_local! {
    /// Tests inject the installed plugin servers instead of reading
    /// `~/vicuna/plugins` (`(config, consented)`).
    pub static TEST_SERVERS: std::cell::RefCell<Option<Vec<(McpServerConfig, bool)>>> = const { std::cell::RefCell::new(None) };
}

/// Every installed plugin MCP server with whether the user consented.
pub fn all_servers() -> Vec<(McpServerConfig, bool)> {
    #[cfg(test)]
    if let Some(v) = TEST_SERVERS.with(|t| t.borrow().clone()) {
        return v;
    }
    let mut out = Vec::new();
    for (m, dir) in crate::plugins::installed_manifests() {
        if m.mcp_servers.is_empty() {
            continue;
        }
        let consent = read_consent(&dir);
        for s in &m.mcp_servers {
            out.push((to_config(&m.id, &m.name, s, &dir), consented(&dir, &consent, s)));
        }
    }
    out.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    out
}

/// Consented plugin servers (enabled flag still false; `mcp.rs` applies
/// `pluginMcpEnabled`).
pub fn consented_servers() -> Vec<McpServerConfig> {
    all_servers().into_iter().filter(|(_, ok)| *ok).map(|(c, _)| c).collect()
}

/// The plugin owning a server id (consented or not), by display name.
pub fn owner(id: &str) -> Option<String> {
    all_servers().into_iter().find(|(c, _)| c.id.eq_ignore_ascii_case(id.trim()))
        .map(|(c, _)| c.plugin_name.unwrap_or_default())
}

/// Server ids one plugin contributes (for disconnect on uninstall/revoke).
pub fn ids_for(m: &crate::plugins::Manifest) -> Vec<String> {
    m.mcp_servers.iter().map(|s| server_id(&m.id, &s.id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srv(v: Value) -> PluginMcpServer {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn manifest_validation() {
        let ok = [
            json!({"id": "search", "label": "Search", "type": "http", "url": "https://mcp.example.com/mcp"}),
            json!({"id": "local", "type": "http", "url": "http://127.0.0.1:8123/mcp"}),
            json!({"id": "files", "type": "stdio", "command": "files-mcp", "args": ["--stdio", "--root=."], "env": {"FILES_MODE": "ro"}}),
        ];
        validate("demo", &ok.iter().cloned().map(srv).collect::<Vec<_>>()).unwrap();
        let bad = [
            json!({"id": "a", "type": "http", "url": "http://example.com/mcp"}),
            json!({"id": "a", "type": "http", "url": "ftp://example.com"}),
            json!({"id": "a", "type": "http", "url": "https://user:pw@example.com"}),
            json!({"id": "a", "type": "http"}),
            json!({"id": "a", "type": "http", "url": "https://x.dev", "command": "x"}),
            json!({"id": "a", "type": "stdio", "command": "/usr/bin/x"}),
            json!({"id": "a", "type": "stdio", "command": "../x"}),
            json!({"id": "a", "type": "stdio", "command": "x", "args": ["a; rm -rf ~"]}),
            json!({"id": "a", "type": "stdio", "command": "x", "args": ["$(id)"]}),
            json!({"id": "a", "type": "stdio", "command": "x", "env": {"LD_PRELOAD": "/x.so"}}),
            json!({"id": "a", "type": "stdio", "command": "x", "env": {"PATH": "/evil"}}),
            json!({"id": "a", "type": "stdio", "command": "x", "env": {"NODE_OPTIONS": "--require=x"}}),
            json!({"id": "a", "type": "stdio", "command": "x", "env": {"DYLD_INSERT_LIBRARIES": "x"}}),
            json!({"id": "a", "type": "stdio", "command": "x", "env": {"GITHUB_TOKEN": "ghp_x"}}),
            json!({"id": "a", "type": "stdio", "command": "x", "env": {"lower": "x"}}),
            json!({"id": "a", "type": "stdio", "url": "https://x.dev", "command": "x"}),
            json!({"id": "a", "type": "sse", "url": "https://x.dev"}),
            json!({"id": "A_b", "type": "http", "url": "https://x.dev"}),
            json!({"id": "a/b", "type": "http", "url": "https://x.dev"}),
        ];
        for b in bad {
            assert!(validate("demo", &[srv(b.clone())]).is_err(), "{b}");
        }
        let dup = srv(json!({"id": "a", "type": "http", "url": "https://x.dev"}));
        assert!(validate("demo", &[dup.clone(), dup]).unwrap_err().contains("duplicate"));
        // unknown fields (e.g. headers with a token) are refused at parse time
        assert!(serde_json::from_value::<PluginMcpServer>(json!({"id": "a", "type": "http", "url": "https://x.dev", "headers": {"Authorization": "x"}})).is_err());
        assert_eq!(server_id("demo", "search"), "demo-search");
    }

    #[test]
    fn consent_round_trip_and_invalidation() {
        let tmp = std::env::temp_dir().join(format!("vicuna-mcp-consent-{}-{}", std::process::id(), crate::plugins::now_ms()));
        std::fs::create_dir_all(&tmp).unwrap();
        struct Dir(std::path::PathBuf);
        impl Dir { fn path(&self) -> &Path { &self.0 } }
        impl Drop for Dir { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let dir = Dir(tmp);
        let s = srv(json!({"id": "files", "type": "stdio", "command": "files-mcp", "args": ["--stdio"]}));
        let list = vec![s.clone()];
        assert!(!consented(dir.path(), &read_consent(dir.path()), &s));
        assert_eq!(pending(dir.path(), &read_consent(dir.path()), &list).len(), 1);
        // a mismatched echo is refused
        assert!(grant(dir.path(), &list, &[json!({"id": "files", "type": "stdio", "command": "files-mcp", "args": ["--other"]})], 1).is_err());
        assert!(grant(dir.path(), &list, &[json!({"id": "nope", "type": "stdio"})], 1).is_err());
        grant(dir.path(), &list, &[json!({"id": "files", "type": "stdio", "command": "files-mcp", "args": ["--stdio"], "env": {}})], 1).unwrap();
        assert!(consented(dir.path(), &read_consent(dir.path()), &s));
        // unchanged after an upgrade -> still consented; changed args/url -> not
        let mut changed = s.clone();
        changed.args.push("--write".into());
        assert!(!consented(dir.path(), &read_consent(dir.path()), &changed));
        let mut env = s.clone();
        env.env.insert("FILES_MODE".into(), "rw".into());
        assert!(!consented(dir.path(), &read_consent(dir.path()), &env));
        revoke(dir.path(), Some("files")).unwrap();
        assert!(!consented(dir.path(), &read_consent(dir.path()), &s));

        let h = srv(json!({"id": "web", "type": "http", "url": "https://a.dev/mcp"}));
        grant(dir.path(), std::slice::from_ref(&h), &[json!({"id": "web", "type": "http", "url": "https://a.dev/mcp"})], 2).unwrap();
        let mut moved = h.clone();
        moved.url = Some("https://b.dev/mcp".into());
        assert!(consented(dir.path(), &read_consent(dir.path()), &h) && !consented(dir.path(), &read_consent(dir.path()), &moved));
        revoke(dir.path(), None).unwrap();
        assert!(read_consent(dir.path()).is_empty());
    }

    #[test]
    fn bundled_binary_validation() {
        let plat = crate::plugins::current_platform();
        let ok = [
            json!({"id": "img", "type": "stdio", "binaries": {"macos-aarch64": "img-mcp-macos-aarch64", "linux-x86_64": "img-mcp-linux-x86_64"}, "args": ["--stdio"]}),
            json!({"id": "img", "type": "stdio", "entrypoint": "target/release/img-mcp"}),
        ];
        for o in ok {
            validate("demo", &[srv(o.clone())]).unwrap_or_else(|e| panic!("{o}: {e}"));
        }
        let bad = [
            json!({"id": "a", "type": "stdio", "command": "x", "binaries": {"linux-x86_64": "x"}}),
            json!({"id": "a", "type": "stdio", "command": "x", "entrypoint": "bin/x"}),
            json!({"id": "a", "type": "stdio"}),
            json!({"id": "a", "type": "http", "url": "https://x.dev", "binaries": {"linux-x86_64": "x"}}),
            json!({"id": "a", "type": "http", "url": "https://x.dev", "entrypoint": "bin/x"}),
            json!({"id": "a", "type": "stdio", "binaries": {"linux-x86_64": "../x"}}),
            json!({"id": "a", "type": "stdio", "binaries": {"linux-x86_64": "bin/x"}}),
            json!({"id": "a", "type": "stdio", "binaries": {"linux-x86_64": "a\\b"}}),
            json!({"id": "a", "type": "stdio", "binaries": {"plan9-mips": "x"}}),
            json!({"id": "a", "type": "stdio", "entrypoint": "../x"}),
            json!({"id": "a", "type": "stdio", "entrypoint": "/usr/bin/x"}),
        ];
        for b in bad {
            assert!(validate("demo", &[srv(b.clone())]).is_err(), "{b}");
        }
        assert!(srv(json!({"id": "a", "type": "stdio", "binaries": {plat.clone(): "x"}})).bundled());
    }

    #[test]
    fn bundled_binary_consent_binds_sha256() {
        let tmp = std::env::temp_dir().join(format!("vicuna-mcp-bin-{}-{}", std::process::id(), crate::plugins::now_ms()));
        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        let plat = crate::plugins::current_platform();
        let s = srv(json!({"id": "img", "type": "stdio", "binaries": {plat: "img-mcp"}, "args": ["--stdio"]}));
        let list = vec![s.clone()];
        // nothing installed: no binary to approve, never consented
        assert!(resolve_bundled_binary(&tmp, &s).is_none());
        assert!(grant(&tmp, &list, &[json!({"id": "img", "type": "stdio", "args": ["--stdio"], "binaryAsset": "img-mcp"})], 1).unwrap_err().contains("missing"));
        std::fs::write(tmp.join("bin").join("img-mcp"), b"v1").unwrap();
        let l = s.launch_in(&tmp);
        assert_eq!((l.binary_asset.as_deref(), l.binary_sha256.clone()), (Some("img-mcp"), Some(sha256_hex(b"v1"))));
        let d = describe(&s, &Consent::new(), "demo", &tmp);
        assert_eq!((d["bundled"].as_bool(), d["binaryAsset"].as_str(), d["installed"].as_bool()), (Some(true), Some("img-mcp"), Some(true)));
        // a stale digest is refused, the shown one granted
        assert!(grant(&tmp, &list, &[json!({"id": "img", "type": "stdio", "args": ["--stdio"], "binaryAsset": "img-mcp", "binarySha256": sha256_hex(b"v0")})], 1).is_err());
        grant(&tmp, &list, &[json!({"id": "img", "type": "stdio", "args": ["--stdio"], "binaryAsset": "img-mcp", "binarySha256": sha256_hex(b"v1")})], 1).unwrap();
        assert!(consented(&tmp, &read_consent(&tmp), &s));
        // command points at the absolute installed binary
        let cfg = to_config("demo", "Demo", &s, &tmp);
        let cmd = cfg.command.unwrap();
        assert!(Path::new(&cmd[0]).is_absolute() && cmd[0].ends_with("img-mcp") && cmd[1] == "--stdio", "{cmd:?}");
        // new bytes -> consent dropped
        std::fs::write(tmp.join("bin").join("img-mcp"), b"v2").unwrap();
        assert!(!consented(&tmp, &read_consent(&tmp), &s));
        std::fs::write(tmp.join("bin").join("img-mcp"), b"v1").unwrap();
        assert!(consented(&tmp, &read_consent(&tmp), &s));
        // a symlink is never resolved
        #[cfg(unix)]
        {
            std::fs::remove_file(tmp.join("bin").join("img-mcp")).unwrap();
            std::fs::write(tmp.join("real"), b"v1").unwrap();
            std::os::unix::fs::symlink(tmp.join("real"), tmp.join("bin").join("img-mcp")).unwrap();
            assert!(resolve_bundled_binary(&tmp, &s).is_none());
            assert!(!consented(&tmp, &read_consent(&tmp), &s));
        }
        // command servers keep the old consent shape (no binary fields)
        let c = srv(json!({"id": "files", "type": "stdio", "command": "files-mcp"}));
        let v = serde_json::to_value(c.launch_in(&tmp)).unwrap();
        assert!(v.get("binaryAsset").is_none() && v.get("binarySha256").is_none(), "{v}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn gem(secrets: Value) -> PluginMcpServer {
        srv(json!({"id": "gem", "type": "stdio", "command": "gem-mcp", "env": {"GEM_MODE": "ro"}, "secrets": secrets}))
    }

    #[test]
    fn secrets_validation() {
        let ok = gem(json!([
            {"key": "GEMINI_API_KEY", "label": "Gemini API key", "description": "From AI Studio",
             "helpUrl": "https://aistudio.google.com/apikey", "placeholder": "AIza…", "required": true},
            {"key": "GEM_ORG", "label": "Org"}
        ]));
        validate("demo", &[ok.clone()]).unwrap();
        assert!(!ok.secrets[1].required);
        let bad = [
            json!([{"key": "lower", "label": "x"}]),
            json!([{"key": "PATH", "label": "x"}]),
            json!([{"key": "LD_PRELOAD", "label": "x"}]),
            json!([{"key": "NODE_OPTIONS", "label": "x"}]),
            json!([{"key": "A_KEY", "label": "x"}, {"key": "A_KEY", "label": "y"}]),
            json!([{"key": "GEM_MODE", "label": "collides"}]),
            json!([{"key": "A_KEY", "label": ""}]),
            json!([{"key": "A_KEY", "label": "x".repeat(61)}]),
            json!([{"key": "A_KEY", "label": "x", "description": "d".repeat(201)}]),
            json!([{"key": "A_KEY", "label": "x", "placeholder": "p".repeat(81)}]),
            json!([{"key": "A_KEY", "label": "x", "helpUrl": "http://example.com"}]),
            json!([{"key": "A_KEY", "label": "x", "helpUrl": "javascript:alert(1)"}]),
            json!((0..9).map(|i| json!({"key": format!("K{i}"), "label": "x"})).collect::<Vec<_>>()),
        ];
        for b in bad {
            assert!(validate("demo", &[gem(b.clone())]).is_err(), "{b}");
        }
        // http servers sign in with OAuth, not env secrets
        let h = srv(json!({"id": "web", "type": "http", "url": "https://a.dev/mcp", "secrets": [{"key": "A_KEY", "label": "x"}]}));
        assert!(validate("demo", &[h]).unwrap_err().contains("stdio"));
        // unknown secret fields are refused
        assert!(serde_json::from_value::<PluginMcpServer>(json!({"id": "a", "type": "stdio", "command": "x", "secrets": [{"key": "A", "label": "x", "value": "baked"}]})).is_err());
    }

    fn tinted(settings: Value) -> PluginMcpServer {
        srv(json!({"id": "studio", "type": "stdio", "command": "studio-mcp", "env": {"STUDIO_MODE": "x"},
                   "secrets": [{"key": "STUDIO_KEY", "label": "k"}], "settings": settings}))
    }

    #[test]
    fn settings_validation() {
        let theme = json!({"key": "STUDIO_THEME", "label": "Theme", "type": "select", "default": "dark",
                           "options": [{"value": "dark", "label": "Dark"}, {"value": "light", "label": "Light"}]});
        let tint = json!({"key": "STUDIO_ACCENT", "label": "Tint", "type": "color", "default": "#0b84f3"});
        validate("demo", &[tinted(json!([theme.clone(), tint.clone()]))]).unwrap();
        let opt = |v: &str| json!([{"value": v, "label": "x"}]);
        let bad = [
            json!([{"key": "STUDIO_THEME", "label": "x", "type": "text"}]),
            json!([{"key": "STUDIO_THEME", "label": "x", "type": "select"}]),
            json!([{"key": "STUDIO_THEME", "label": "x", "type": "select", "options": opt("a b")}]),
            json!([{"key": "STUDIO_THEME", "label": "x", "type": "select", "options": opt("$(rm)")}]),
            json!([{"key": "STUDIO_THEME", "label": "x", "type": "select", "options": opt("a"), "default": "b"}]),
            json!([{"key": "STUDIO_ACCENT", "label": "x", "type": "color", "default": "red"}]),
            json!([{"key": "STUDIO_ACCENT", "label": "x", "type": "color", "options": opt("a")}]),
            json!([{"key": "PATH", "label": "x", "type": "color"}]),
            json!([{"key": "STUDIO_TOKEN", "label": "x", "type": "color"}]),
            json!([{"key": "STUDIO_MODE", "label": "collides with env", "type": "color"}]),
            json!([{"key": "STUDIO_KEY", "label": "collides with secret", "type": "color"}]),
            json!([tint.clone(), tint.clone()]),
        ];
        for b in bad {
            assert!(validate("demo", &[tinted(b.clone())]).is_err(), "{b}");
        }
        let h = srv(json!({"id": "web", "type": "http", "url": "https://a.dev/mcp", "settings": [tint]}));
        assert!(validate("demo", &[h]).unwrap_err().contains("stdio"));
    }

    #[test]
    fn settings_store_only_allowed_values_with_defaults() {
        let dir = std::env::temp_dir().join(format!("vicuna-mcp-settings-{}-{}", std::process::id(), crate::plugins::now_ms()));
        let s = tinted(json!([
            {"key": "STUDIO_THEME", "label": "Theme", "type": "select", "default": "dark",
             "options": [{"value": "dark", "label": "Dark"}, {"value": "light", "label": "Light"}]},
            {"key": "STUDIO_ACCENT", "label": "Tint", "type": "color"}
        ]));
        let m = |v: Value| v.as_object().unwrap().clone();
        // defaults before anything is stored; a color without default is unset
        let v = setting_values(&s, &read_settings_in(&dir, "demo"));
        assert_eq!((v.get("STUDIO_THEME").map(String::as_str), v.get("STUDIO_ACCENT")), (Some("dark"), None));
        set_settings_in(&dir, "demo", &s, &m(json!({"STUDIO_THEME": "light", "STUDIO_ACCENT": "#D1242F"}))).unwrap();
        for bad in [json!({"STUDIO_THEME": "neon"}), json!({"STUDIO_ACCENT": "#12345"}), json!({"STUDIO_ACCENT": "#1234567"}),
                    json!({"OTHER": "x"}), json!({"STUDIO_THEME": 1})] {
            assert!(set_settings_in(&dir, "demo", &s, &m(bad.clone())).is_err(), "{bad}");
        }
        let st = setting_status(&s, &read_settings_in(&dir, "demo"));
        assert_eq!((st[0]["value"].as_str(), st[1]["value"].as_str()), (Some("light"), Some("#D1242F")));
        assert_eq!(st[0]["options"][1]["label"].as_str(), Some("Light"));
        // "" resets to the default; a stored value an upgrade no longer allows falls back too
        set_settings_in(&dir, "demo", &s, &m(json!({"STUDIO_THEME": ""}))).unwrap();
        assert_eq!(setting_values(&s, &read_settings_in(&dir, "demo"))["STUDIO_THEME"], "dark");
        let mut narrowed = s.clone();
        narrowed.settings[0].options.retain(|o| o.value == "dark");
        set_settings_in(&dir, "demo", &s, &m(json!({"STUDIO_THEME": "light"}))).unwrap();
        assert_eq!(setting_values(&narrowed, &read_settings_in(&dir, "demo"))["STUDIO_THEME"], "dark");
        // uninstall forgets settings with the secrets
        remove_secrets_in(&dir, "demo").unwrap();
        assert!(!dir.join("demo-mcp-settings.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secrets_persist_owner_only_masked_and_removed() {
        let dir = std::env::temp_dir().join(format!("vicuna-mcp-secrets-{}-{}", std::process::id(), crate::plugins::now_ms()));
        let s = gem(json!([{"key": "GEMINI_API_KEY", "label": "Key"}, {"key": "GEM_ORG", "label": "Org"}]));
        let m = |v: Value| v.as_object().unwrap().clone();
        set_secrets_in(&dir, "demo", &s, &m(json!({"GEMINI_API_KEY": "AIzaSy-abcdef-WXYZ", "GEM_ORG": "acme"}))).unwrap();
        let path = secrets_path_in(&dir, "demo");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // undeclared keys and multi-line values are refused
        assert!(set_secrets_in(&dir, "demo", &s, &m(json!({"OTHER": "x"}))).is_err());
        assert!(set_secrets_in(&dir, "demo", &s, &m(json!({"GEM_ORG": "a\nb"}))).is_err());
        let st = secret_status(&s, &read_secrets_in(&dir, "demo"));
        let text = serde_json::to_string(&st).unwrap();
        assert!(!text.contains("AIzaSy-abcdef") && !text.contains("acme"), "{text}");
        assert_eq!((st[0]["configured"].as_bool(), st[0]["tail"].as_str()), (Some(true), Some("WXYZ")));
        assert_eq!(st[1]["tail"].as_str(), Some(""), "short values show no tail");
        // omitted keys stay, "" removes
        set_secrets_in(&dir, "demo", &s, &m(json!({"GEM_ORG": ""}))).unwrap();
        let st = secret_status(&s, &read_secrets_in(&dir, "demo"));
        assert_eq!((st[0]["configured"].as_bool(), st[1]["configured"].as_bool()), (Some(true), Some(false)));
        assert!(st[1]["tail"].is_null());
        // injection merges only declared, stored keys into a stdio env
        let mut cfg = to_config("demo", "Demo", &s, Path::new("/nonexistent"));
        apply_secrets(&mut cfg, declared_values(&s, &read_secrets_in(&dir, "demo")));
        let env = cfg.env.clone().unwrap();
        assert_eq!((env["GEMINI_API_KEY"].as_str(), env["GEM_MODE"].as_str()), ("AIzaSy-abcdef-WXYZ", "ro"));
        redact(&mut cfg, &declared_values(&s, &read_secrets_in(&dir, "demo")));
        assert!(!cfg.env.unwrap().contains_key("GEMINI_API_KEY"));
        clear_secrets_in(&dir, "demo", "gem").unwrap();
        assert!(!path.exists(), "an empty store leaves no file");
        set_secrets_in(&dir, "demo", &s, &m(json!({"GEM_ORG": "acme"}))).unwrap();
        remove_secrets_in(&dir, "demo").unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_is_plugin_tagged_and_disabled() {
        let c = to_config("demo", "Demo", &srv(json!({"id": "web", "type": "http", "url": "https://a.dev/mcp"})), Path::new("/nonexistent"));
        assert_eq!((c.id.as_str(), c.enabled, c.plugin_id.as_deref(), c.plugin_name.as_deref()), ("demo-web", false, Some("demo"), Some("Demo")));
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!((v["pluginId"].as_str(), v["pluginName"].as_str()), (Some("demo"), Some("Demo")));
        let s = to_config("demo", "Demo", &srv(json!({"id": "f", "type": "stdio", "command": "definitely-not-installed-xyz", "args": ["a"]})), Path::new("/nonexistent"));
        assert_eq!(s.command.unwrap(), vec!["definitely-not-installed-xyz".to_string(), "a".into()]);
    }

    #[test]
    fn action_validation() {
        let with = |acts: Value| srv(json!({"id": "s", "type": "stdio", "command": "x", "actions": acts}));
        validate("demo", &[with(json!([
            {"id": "start", "label": "Start & open", "tool": "studio_start", "args": {"project": "a"}, "open": true},
            {"id": "stop", "label": "Stop", "tool": "studio_stop"}
        ]))]).unwrap();
        for bad in [
            json!([{"id": "Start", "label": "x", "tool": "t"}]),
            json!([{"id": "a", "label": "", "tool": "t"}]),
            json!([{"id": "a", "label": "x".repeat(25), "tool": "t"}]),
            json!([{"id": "a", "label": "x", "tool": "rm -rf"}]),
            json!([{"id": "a", "label": "x", "tool": "t", "args": [1]}]),
            json!([{"id": "a", "label": "x", "tool": "t", "args": {"k": "v".repeat(3000)}}]),
            json!([{"id": "a", "label": "x", "tool": "t"}, {"id": "a", "label": "y", "tool": "t"}]),
            json!((0..7).map(|i| json!({"id": format!("a{i}"), "label": "x", "tool": "t"})).collect::<Vec<_>>()),
        ] {
            assert!(validate("demo", &[with(bad.clone())]).is_err(), "{bad}");
        }
        assert!(serde_json::from_value::<PluginMcpServer>(json!({"id": "s", "type": "stdio", "command": "x", "actions": [{"id": "a", "label": "x", "tool": "t", "shell": "ls"}]})).is_err());
    }

    #[test]
    fn loopback_url_is_strict() {
        assert_eq!(loopback_url("http://127.0.0.1:6080/vnc.html?autoconnect=1").as_deref(), Some("http://127.0.0.1:6080/vnc.html?autoconnect=1"));
        assert_eq!(loopback_url("  http://localhost:9/  ").as_deref(), Some("http://localhost:9/"));
        assert_eq!(loopback_url("http://[::1]:6080/"), Some("http://[::1]:6080/".to_string()));
        for bad in ["https://evil.example/x", "http://user:pw@localhost:1/", "http://192.168.1.4:6080/", "file:///etc/passwd", "javascript:alert(1)", "", "localhost:6080"] {
            assert_eq!(loopback_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn action_url_only_loopback() {
        assert_eq!(action_url(r#"{"running": true, "url": "http://localhost:3123/Main"}"#).as_deref(), Some("http://localhost:3123/Main"));
        assert_eq!(action_url("Studio up at http://127.0.0.1:3123/Main, enjoy").as_deref(), Some("http://127.0.0.1:3123/Main"));
        assert_eq!(action_url(r#"{"url": "https://evil.example/x"} see http://localhost:9/"#).as_deref(), Some("http://localhost:9/"));
        assert_eq!(action_url("https://evil.example/x"), None);
        assert_eq!(action_url("http://user:pw@localhost:1/"), None);
        assert_eq!(action_url("file:///etc/passwd javascript:alert(1)"), None);
        assert_eq!(action_url("stopped"), None);
    }
}
