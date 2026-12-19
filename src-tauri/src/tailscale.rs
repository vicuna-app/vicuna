// Tailscale helpers shared by `vicuna serve --tailscale` (bridge/src/cli.rs)
// and the `port_expose` server action (a remote window opening a
// `localhost:<port>` link from the Browser tab, see AGENTS.md #98).

use std::path::{Path, PathBuf};
use std::process::Command;

fn run_ok(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { stdout.trim().to_string() } else { err })
    }
}

const TAILSCALE_SPOTS: &[&str] = &[
    "/opt/tailscale/tailscale",
    "/usr/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/usr/sbin/tailscale",
    "/opt/homebrew/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

/// Where distrobox/toolbox mount the host's filesystem inside a container.
const HOST_ROOT: &str = "/run/host";

const TAILSCALE_SOCKETS: &[&str] = &["/run/tailscale/tailscaled.sock", "/var/run/tailscale/tailscaled.sock"];

/// The tailscale CLI and, when the daemon's socket is only reachable through
/// the host mount, an explicit `--socket`. PATH first, then the usual install
/// spots (SteamOS keeps it in /opt/tailscale; the macOS app ships the CLI
/// inside the bundle), then the same spots under `/run/host`: inside a
/// distrobox/toolbox container the host's tailscale isn't on the container's
/// filesystem, but the host root is mounted there (SteamOS + distrobox, hit
/// live). `exists` is injected for tests.
pub fn find_tailscale(path_env: Option<&std::ffi::OsStr>, exists: impl Fn(&Path) -> bool) -> Option<(PathBuf, Option<PathBuf>)> {
    let on_path = path_env.into_iter().flat_map(std::env::split_paths).map(|d| d.join("tailscale"));
    let spots = TAILSCALE_SPOTS.iter().map(PathBuf::from);
    let host = TAILSCALE_SPOTS.iter().map(|s| Path::new(HOST_ROOT).join(s.trim_start_matches('/')));
    let bin = on_path.chain(spots).chain(host).find(|p| exists(p))?;
    // the CLI's default socket paths; distrobox usually links them to the
    // host's, but a plain container may not
    let socket = if TAILSCALE_SOCKETS.iter().any(|s| exists(Path::new(s))) {
        None
    } else {
        TAILSCALE_SOCKETS
            .iter()
            .map(|s| Path::new(HOST_ROOT).join(s.trim_start_matches('/')))
            .find(|p| exists(p))
    };
    Some((bin, socket))
}

/// `tailscale [--socket=…] <args>` for the CLI found by `find_tailscale`.
fn tailscale_cmd(ts: &(PathBuf, Option<PathBuf>), args: &[&str]) -> Command {
    let mut c = Command::new(&ts.0);
    if let Some(sock) = &ts.1 {
        c.arg(format!("--socket={}", sock.display()));
    }
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// HTTPS port already proxying to `127.0.0.1:<backend_port>` (or
/// `localhost:<backend_port>`), if any. `status` is `tailscale serve status --json`.
fn port_proxying_to(status: &serde_json::Value, backend_port: u16) -> Option<u16> {
    let targets = [format!("http://127.0.0.1:{backend_port}"), format!("http://localhost:{backend_port}")];
    let web = status.get("Web")?.as_object()?;
    web.iter().find_map(|(hostport, cfg)| {
        let proxies_us = cfg
            .get("Handlers")
            .and_then(|h| h.as_object())
            .is_some_and(|h| h.values().any(|v| v.get("Proxy").and_then(|p| p.as_str()).is_some_and(|p| targets.iter().any(|t| t == p))));
        if proxies_us { hostport.rsplit(':').next().and_then(|p| p.parse().ok()) } else { None }
    })
}

fn used_ports(status: &serde_json::Value) -> Vec<u16> {
    status
        .get("TCP")
        .and_then(|t| t.as_object())
        .map(|t| t.keys().filter_map(|k| k.parse().ok()).collect())
        .unwrap_or_default()
}

/// Pick the HTTPS port: one already proxying to us (idempotent restarts), else
/// the first free one from 8443 up.
pub fn pick_https_port(status: &serde_json::Value, backend_port: u16, wanted: Option<u16>) -> u16 {
    if let Some(p) = port_proxying_to(status, backend_port) {
        if wanted.is_none_or(|w| w == p) {
            return p;
        }
    }
    if let Some(w) = wanted {
        return w;
    }
    let used = used_ports(status);
    (8443..=8499).find(|p| !used.contains(p)).unwrap_or(8443)
}

/// HTTPS port for sharing local `port` through its proxy on `proxy`: reuse
/// one already pointing at the proxy, or at `port` itself (a share made
/// before the proxy existed), or the `port`-numbered entry whose backend is
/// a dead loopback port (this proxy's predecessor, from before a server
/// restart; `alive` probes it). Else the same number when tailscale isn't
/// serving anything there (so `localhost:5199` becomes `<host>.ts.net:5199`),
/// else the first free from 8443. Never takes over a live foreign share.
pub fn pick_local_https_port(status: &serde_json::Value, port: u16, proxy: u16, alive: impl Fn(u16) -> bool) -> u16 {
    if let Some(p) = port_proxying_to(status, proxy).or_else(|| port_proxying_to(status, port)) {
        return p;
    }
    let shares = local_shares(status);
    if shares.iter().any(|(h, l)| *h == port && !alive(*l)) {
        return port;
    }
    let used = used_ports(status);
    if !used.contains(&port) {
        return port;
    }
    (8443..=8499).find(|p| !used.contains(p) && *p != port).unwrap_or(8443)
}

fn locate() -> Result<(PathBuf, Option<PathBuf>), String> {
    let path_env = std::env::var_os("PATH");
    find_tailscale(path_env.as_deref(), |p| p.exists()).ok_or_else(|| {
        "tailscale is not installed (https://tailscale.com/download). In a container, install it on the host; \
         Vicuna also looks under /run/host"
            .to_string()
    })
}

/// Is a tailscale CLI reachable here?
pub fn available() -> bool {
    locate().is_ok()
}

fn serve_status(ts: &(PathBuf, Option<PathBuf>)) -> serde_json::Value {
    run_ok(&mut tailscale_cmd(ts, &["serve", "status", "--json"]))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// `tailscale serve --bg --https=<https> http://127.0.0.1:<backend>` and
/// return `https://<MagicDNS>:<https>`.
fn serve(ts: &(PathBuf, Option<PathBuf>), https: u16, backend_port: u16) -> Result<String, String> {
    run_ok(&mut tailscale_cmd(ts, &["serve", "--bg", &format!("--https={https}"), &format!("http://127.0.0.1:{backend_port}")]))
        .map_err(|e| {
            if e.to_lowercase().contains("access denied") || e.to_lowercase().contains("operator") {
                format!("{e}\n  fix: sudo tailscale set --operator=$USER   (then run this again)")
            } else {
                e
            }
        })?;
    let me: serde_json::Value = run_ok(&mut tailscale_cmd(ts, &["status", "--self", "--json"]))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let dns = me
        .pointer("/Self/DNSName")
        .and_then(|d| d.as_str())
        .map(|d| d.trim_end_matches('.').to_string())
        .filter(|d| !d.is_empty())
        .ok_or("tailscale serve is on, but MagicDNS/HTTPS isn't enabled for this tailnet (admin console → DNS)")?;
    Ok(format!("https://{dns}:{https}"))
}

/// Expose Vicuna's own server (`vicuna serve --tailscale`). Errors carry a
/// hint for the usual permission problem.
pub fn tailscale_expose(backend_port: u16, wanted: Option<u16>) -> Result<String, String> {
    let ts = locate()?;
    let https = pick_https_port(&serve_status(&ts), backend_port, wanted);
    serve(&ts, https, backend_port)
}

/// Port Vicuna's own server listens on (set by `server::bind`).
static SERVER_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

pub fn set_server_port(port: u16) {
    SERVER_PORT.store(port, std::sync::atomic::Ordering::Relaxed);
}

/// Never put Vicuna's own server or the `lb` daemon (browser control with no
/// auth of its own) on the tailnet.
pub fn share_allowed(port: u16, own: u16) -> Result<(), String> {
    if port == 0 {
        return Err("port must be 1-65535".into());
    }
    if port == own {
        return Err("that is Vicuna's own server port; it is not shared this way".into());
    }
    let lb_base = crate::browser::lb_port().min(crate::browser::LB_PORT);
    if crate::browser::managed_ports(lb_base).contains(&port) || port == crate::browser::lb_port() {
        return Err("that is the browser engine's port; it is not shared".into());
    }
    Ok(())
}

fn listening(port: u16) -> bool {
    let t = std::time::Duration::from_millis(800);
    ["127.0.0.1", "[::1]"].iter().any(|h| {
        format!("{h}:{port}").parse().is_ok_and(|a| std::net::TcpStream::connect_timeout(&a, t).is_ok())
    })
}

/// Before sharing (`share_proxy::share`): a permitted port that something
/// answers on. Blocking (connect probe).
pub fn check_shareable(port: u16) -> Result<(), String> {
    share_allowed(port, SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed))?;
    if !listening(port) {
        return Err(format!("nothing is listening on localhost:{port} on the server; start it first"));
    }
    Ok(())
}

/// Point a tailnet HTTPS port at the Host-rewriting proxy (`proxy`) for
/// local `port`. Blocking (runs the tailscale CLI).
pub fn expose_via_proxy(port: u16, proxy: u16) -> Result<String, String> {
    let ts = locate()?;
    let https = pick_local_https_port(&serve_status(&ts), port, proxy, listening);
    serve(&ts, https, proxy)
}

/// Current `tailscale serve` shares that proxy to a local port:
/// (https port, local port), sorted by https port.
pub fn local_shares(status: &serde_json::Value) -> Vec<(u16, u16)> {
    let mut out: Vec<(u16, u16)> = Vec::new();
    let Some(web) = status.get("Web").and_then(|w| w.as_object()) else { return out };
    for (hostport, cfg) in web {
        let Some(https) = hostport.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else { continue };
        let Some(handlers) = cfg.get("Handlers").and_then(|h| h.as_object()) else { continue };
        for h in handlers.values() {
            let Some(proxy) = h.get("Proxy").and_then(|p| p.as_str()) else { continue };
            let local = proxy
                .strip_prefix("http://127.0.0.1:")
                .or_else(|| proxy.strip_prefix("http://localhost:"))
                .and_then(|r| r.trim_end_matches('/').parse::<u16>().ok());
            if let Some(local) = local {
                out.push((https, local));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `local_shares` with share proxies (proxy port -> target port, from
/// `share_proxy::running`) resolved to the port they forward to.
fn resolve_proxies(shares: Vec<(u16, u16)>, proxies: &std::collections::HashMap<u16, u16>) -> Vec<(u16, u16)> {
    let mut out: Vec<(u16, u16)> = shares.into_iter().map(|(h, l)| (h, proxies.get(&l).copied().unwrap_or(l))).collect();
    out.sort();
    out.dedup();
    out
}

/// HTTPS ports serving local `port`: directly, through a running proxy, or
/// through a dead proxy left from before a server restart (the `port`-numbered
/// entry whose loopback backend nobody answers on), so `stop` still works
/// after a restart.
fn shares_of(shares: &[(u16, u16)], port: u16, proxies: &std::collections::HashMap<u16, u16>, alive: impl Fn(u16) -> bool) -> Vec<u16> {
    let mut out: Vec<u16> = shares
        .iter()
        .filter(|(h, l)| proxies.get(l).copied().unwrap_or(*l) == port || (*h == port && !proxies.contains_key(l) && !alive(*l)))
        .map(|(h, _)| *h)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `share_port {action: "list"}`: (https port, local port).
pub fn list_local_shares(proxies: &std::collections::HashMap<u16, u16>) -> Result<Vec<(u16, u16)>, String> {
    Ok(resolve_proxies(local_shares(&serve_status(&locate()?)), proxies))
}

// Automatic cleanup is narrower than an explicit stop. Never remove a
// direct share, a repointed port, or a host with additional path handlers.
fn exclusive_proxy_ports(status: &serde_json::Value, proxy: u16) -> Vec<u16> {
    let Some(web) = status.get("Web").and_then(|v| v.as_object()) else { return vec![] };
    local_shares(status).into_iter().filter_map(|(https, local)| {
        let suffix = format!(":{https}");
        let mut hosts = web.iter().filter(|(host, _)| host.ends_with(&suffix));
        let handlers = hosts.next()?.1.get("Handlers")?.as_object()?;
        (local == proxy && hosts.next().is_none() && handlers.len() == 1 && handlers.contains_key("/")).then_some(https)
    }).collect()
}

pub(crate) fn retire_proxy(target: u16, proxy: u16) -> Result<bool, String> {
    let ts = locate()?;
    let status = serve_status(&ts);
    if status.is_null() || listening(target) {
        return Ok(false);
    }
    let ports = exclusive_proxy_ports(&status, proxy);
    if ports.len() != local_shares(&status).iter().filter(|(_, p)| *p == proxy).count() {
        return Ok(false);
    }
    for https in ports {
        run_ok(&mut tailscale_cmd(&ts, &["serve", &format!("--https={https}"), "off"]))?;
    }
    Ok(true)
}

/// `share_port {action: "stop"}`: turn off every HTTPS share proxying to
/// localhost:`port`. Refuses the same ports `share_local_port` does, so an
/// agent can't take down the share Vicuna's own server runs on. Returns the
/// HTTPS ports that were turned off.
pub fn unshare_local_port(port: u16, proxies: &std::collections::HashMap<u16, u16>) -> Result<Vec<u16>, String> {
    share_allowed(port, SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed))?;
    let ts = locate()?;
    let https = shares_of(&local_shares(&serve_status(&ts)), port, proxies, listening);
    for h in &https {
        run_ok(&mut tailscale_cmd(&ts, &["serve", &format!("--https={h}"), "off"]))?;
    }
    Ok(https)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cleanup_only_owns_exclusive_preview_routes() {
        let proxy = json!({"Proxy": "http://127.0.0.1:50200"});
        let other = json!({"Proxy": "http://127.0.0.1:5197"});
        let status = json!({"Web": {
            "deck:5197": {"Handlers": {"/": proxy}},
            "deck:8443": {"Handlers": {"/": other}},
            "deck:8444": {"Handlers": {"/": proxy, "/other": other}},
            "deck:8445": {"Handlers": {"/custom": proxy}}
        }});
        assert_eq!(exclusive_proxy_ports(&status, 50200), vec![5197]);
        assert!(exclusive_proxy_ports(&status, 50201).is_empty());
    }

    #[test]
    fn tailscale_found_on_path_spots_or_host_mount() {
        let has = |set: &'static [&'static str]| move |p: &Path| set.iter().any(|s| Path::new(s) == p);
        // PATH wins
        let path = std::ffi::OsString::from("/x/bin:/y/bin");
        let (bin, sock) = find_tailscale(Some(&path), has(&["/y/bin/tailscale", "/opt/tailscale/tailscale", "/run/tailscale/tailscaled.sock"])).unwrap();
        assert_eq!(bin, PathBuf::from("/y/bin/tailscale"));
        assert_eq!(sock, None);
        // SteamOS host
        let (bin, _) = find_tailscale(None, has(&["/opt/tailscale/tailscale", "/run/tailscale/tailscaled.sock"])).unwrap();
        assert_eq!(bin, PathBuf::from("/opt/tailscale/tailscale"));
        // distrobox on SteamOS: CLI only under /run/host, socket already linked
        let (bin, sock) = find_tailscale(Some(&path), has(&["/run/host/opt/tailscale/tailscale", "/run/tailscale/tailscaled.sock"])).unwrap();
        assert_eq!(bin, PathBuf::from("/run/host/opt/tailscale/tailscale"));
        assert_eq!(sock, None);
        // plain container: socket only through the host mount
        let (_, sock) = find_tailscale(None, has(&["/run/host/usr/bin/tailscale", "/run/host/run/tailscale/tailscaled.sock"])).unwrap();
        assert_eq!(sock, Some(PathBuf::from("/run/host/run/tailscale/tailscaled.sock")));
        assert!(find_tailscale(Some(&path), has(&[])).is_none());
    }

    #[test]
    fn https_port_reuses_ours_else_first_free() {
        let status = json!({
            "TCP": { "8443": {"HTTPS": true}, "8444": {"HTTPS": true}, "8446": {"HTTPS": true} },
            "Web": {
                "deck.ts.net:8443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:6767" } } },
                "deck.ts.net:8446": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:7421" } } }
            }
        });
        assert_eq!(pick_https_port(&status, 7421, None), 8446); // already ours
        assert_eq!(pick_https_port(&status, 7999, None), 8445); // first free
        assert_eq!(pick_https_port(&status, 7999, Some(9000)), 9000);
        assert_eq!(pick_https_port(&serde_json::Value::Null, 7421, None), 8443);
    }

    #[test]
    fn local_shares_lists_proxies_to_local_ports() {
        let status = json!({
            "Web": {
                "deck.ts.net:8446": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:7421" } } },
                "deck.ts.net:1234": { "Handlers": { "/": { "Proxy": "http://localhost:1234" } } },
                "deck.ts.net:9000": { "Handlers": { "/": { "Path": "/srv/files" } } }
            }
        });
        assert_eq!(local_shares(&status), vec![(1234, 1234), (8446, 7421)]);
        assert!(local_shares(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn refuses_own_and_browser_ports() {
        assert!(share_allowed(7421, 7421).is_err());
        assert!(share_allowed(0, 7421).is_err());
        assert!(share_allowed(crate::browser::LB_PORT, 7421).is_err());
        assert!(share_allowed(crate::browser::LB_PORT + 3, 7421).is_err());
        assert!(share_allowed(5199, 7421).is_ok());
    }

    #[test]
    fn share_refuses_a_port_with_nothing_listening() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free = l.local_addr().unwrap().port();
        assert!(listening(free));
        drop(l);
        let e = check_shareable(free).unwrap_err();
        assert!(e.contains("nothing is listening"), "{e}");
    }

    #[test]
    fn local_port_keeps_its_number_unless_taken() {
        let status = json!({
            "TCP": { "8443": {"HTTPS": true}, "5173": {"HTTPS": true}, "9001": {"HTTPS": true} },
            "Web": {
                "deck.ts.net:8443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:7421" } } },
                "deck.ts.net:5173": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } } },
                "deck.ts.net:9001": { "Handlers": { "/": { "Proxy": "http://localhost:5199" } } }
            }
        });
        let live = |_: u16| true;
        assert_eq!(pick_local_https_port(&status, 4000, 40001, live), 4000); // free: same number
        assert_eq!(pick_local_https_port(&status, 5199, 40002, live), 9001); // shared before the proxy existed
        assert_eq!(pick_local_https_port(&status, 3000, 40003, live), 5173); // shared under another number
        assert_eq!(pick_local_https_port(&status, 8443, 40004, live), 8444); // number serves something else
        assert_eq!(pick_local_https_port(&serde_json::Value::Null, 5199, 40005, live), 5199);
        // the current proxy wins; a dead proxy from before a restart is replaced in place
        let proxied = json!({
            "TCP": { "5199": {"HTTPS": true}, "6000": {"HTTPS": true} },
            "Web": {
                "deck.ts.net:5199": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:41000" } } },
                "deck.ts.net:6000": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:41001" } } }
            }
        });
        assert_eq!(pick_local_https_port(&proxied, 5199, 41000, live), 5199);
        assert_eq!(pick_local_https_port(&proxied, 5199, 42000, |p| p != 41000), 5199); // stale: re-point
        assert_eq!(pick_local_https_port(&proxied, 5199, 42000, live), 8443); // live foreign share kept
        assert_eq!(pick_local_https_port(&proxied, 6000, 42001, |_| false), 6000);
    }

    #[test]
    fn stop_finds_direct_proxied_and_stale_shares() {
        let proxies: std::collections::HashMap<u16, u16> = [(41000, 5199)].into_iter().collect();
        let shares = [(5199, 41000), (8450, 5199), (6000, 43000), (8446, 7421)];
        assert_eq!(shares_of(&shares, 5199, &proxies, |_| true), vec![5199, 8450]);
        // after a restart: no running proxy, dead backend on the same-numbered entry
        assert_eq!(shares_of(&shares, 6000, &Default::default(), |_| false), vec![6000]);
        assert!(shares_of(&shares, 6000, &Default::default(), |_| true).is_empty()); // live foreign share kept
        assert!(shares_of(&shares, 7421, &Default::default(), |_| true) == vec![8446]);
    }

    #[test]
    fn listing_resolves_proxies_to_their_targets() {
        let proxies: std::collections::HashMap<u16, u16> = [(41000, 5199)].into_iter().collect();
        assert_eq!(resolve_proxies(vec![(5199, 41000), (8446, 7421)], &proxies), vec![(5199, 5199), (8446, 7421)]);
    }
}
