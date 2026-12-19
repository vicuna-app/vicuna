// Host-rewriting loopback proxy behind `port_expose` / vicuna-mcp
// `share_port` (AGENTS.md #98).
//
// Dev servers reject requests whose Host isn't localhost (Vite: "Blocked
// request. This host is not allowed"; webpack/Next have the same check), and
// `tailscale serve` forwards the tailnet hostname untouched. So a share
// points tailscale at a small proxy on a random loopback port, which forwards
// to `127.0.0.1:<port>` as if the browser had asked for `localhost:<port>`:
// Host, Origin and Referer are rewritten on the way in, Location on the way
// out, and websocket upgrades (HMR) are spliced through. Works for any
// framework with no change to the project's config.
//
// Proxies live in this process. After a server restart the tailscale entry
// points at a dead loopback port until the port is shared again, which
// starts a new proxy and re-points the same HTTPS port at it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::header::{HeaderValue, HOST, LOCATION, ORIGIN, REFERER, UPGRADE};
use hyper_util::rt::TokioIo;

type Body = BoxBody<Bytes, hyper::Error>;

/// target port -> (proxy port, accept task)
static PROXIES: Mutex<Option<HashMap<u16, (u16, tokio::task::JoinHandle<()>)>>> = Mutex::new(None);

fn with_proxies<R>(f: impl FnOnce(&mut HashMap<u16, (u16, tokio::task::JoinHandle<()>)>) -> R) -> R {
    let mut g = PROXIES.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Proxy port -> target port for the proxies running in this process.
pub fn running() -> HashMap<u16, u16> {
    with_proxies(|m| m.iter().filter(|(_, (_, h))| !h.is_finished()).map(|(t, (p, _))| (*p, *t)).collect())
}

/// Serializes `ensure`, so two shares of one port can't each start a proxy
/// and abort the one the other just pointed tailscale at.
static ENSURE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The proxy for `target` and whether this call started it.
pub async fn ensure(target: u16) -> Result<(u16, bool), String> {
    let _guard = ENSURE_LOCK.lock().await;
    if let Some(p) = with_proxies(|m| m.get(&target).filter(|(_, h)| !h.is_finished()).map(|(p, _)| *p)) {
        return Ok((p, false));
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| format!("share proxy: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let task = tokio::spawn(accept_loop(listener, target));
    with_proxies(|m| {
        if let Some((_, old)) = m.insert(target, (port, task)) {
            old.abort();
        }
    });
    Ok((port, true))
}

/// Stop the proxy for `target` (no-op when none runs).
pub fn stop(target: u16) {
    if let Some((_, h)) = with_proxies(|m| m.remove(&target)) {
        h.abort();
    }
}

async fn accept_loop(listener: tokio::net::TcpListener, target: u16) {
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            // e.g. EMFILE: back off instead of spinning a core
            Err(_) => {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                continue;
            }
        };
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| forward(req, target));
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), svc)
                .with_upgrades()
                .await;
        });
    }
}

fn plain(status: u16, msg: &str) -> hyper::Response<Body> {
    let mut r = hyper::Response::new(Full::new(Bytes::from(msg.to_string())).map_err(|n| match n {}).boxed());
    *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::BAD_GATEWAY);
    r
}

/// `https://<public>/x` -> `http://localhost:<target>/x`; anything else is
/// left alone (a cross-site Origin must still look cross-site).
fn to_local(value: &str, public: &str, target: u16) -> Option<String> {
    let rest = value.strip_prefix("https://").or_else(|| value.strip_prefix("http://"))?;
    let (host, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    (host.eq_ignore_ascii_case(public)).then(|| format!("http://localhost:{target}{tail}"))
}

/// Absolute redirects to the local origin go back out as the public one.
fn to_public(value: &str, public: &str, target: u16) -> Option<String> {
    ["http://localhost:", "http://127.0.0.1:"].iter().find_map(|pre| {
        let rest = value.strip_prefix(pre)?.strip_prefix(&target.to_string())?;
        (rest.is_empty() || rest.starts_with('/') || rest.starts_with('?')).then(|| format!("https://{public}{rest}"))
    })
}

/// Rewrite the request head in place; returns the public host it came in on.
fn rewrite_request(headers: &mut hyper::HeaderMap, target: u16) -> String {
    let public = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if let Ok(v) = HeaderValue::from_str(&format!("localhost:{target}")) {
        headers.insert(HOST, v);
    }
    for name in [ORIGIN, REFERER] {
        let new = headers.get(&name).and_then(|v| v.to_str().ok()).and_then(|v| to_local(v, &public, target));
        if let Some(v) = new.and_then(|n| HeaderValue::from_str(&n).ok()) {
            headers.insert(name, v);
        }
    }
    public
}

async fn forward(mut req: hyper::Request<hyper::body::Incoming>, target: u16) -> Result<hyper::Response<Body>, hyper::Error> {
    let public = rewrite_request(req.headers_mut(), target);
    let wants_upgrade = req.headers().contains_key(UPGRADE);
    let client_upgrade = wants_upgrade.then(|| hyper::upgrade::on(&mut req));

    let stream = match tokio::net::TcpStream::connect(("127.0.0.1", target)).await {
        Ok(s) => s,
        Err(_) => return Ok(plain(502, &format!("Nothing is listening on localhost:{target} on the server any more."))),
    };
    let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
        Ok(x) => x,
        Err(e) => return Ok(plain(502, &format!("localhost:{target}: {e}"))),
    };
    tokio::spawn(conn.with_upgrades());
    let mut resp = match sender.send_request(req).await {
        Ok(r) => r,
        Err(e) => return Ok(plain(502, &format!("localhost:{target}: {e}"))),
    };

    if !public.is_empty() {
        let new = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()).and_then(|v| to_public(v, &public, target));
        if let Some(v) = new.and_then(|n| HeaderValue::from_str(&n).ok()) {
            resp.headers_mut().insert(LOCATION, v);
        }
    }

    if resp.status() == hyper::StatusCode::SWITCHING_PROTOCOLS {
        if let Some(client_upgrade) = client_upgrade {
            let server_upgrade = hyper::upgrade::on(&mut resp);
            tokio::spawn(async move {
                if let (Ok(c), Ok(s)) = (client_upgrade.await, server_upgrade.await) {
                    let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(c), &mut TokioIo::new(s)).await;
                }
            });
        }
    }
    Ok(resp.map(|b| b.boxed()))
}

// ------------------------------------------------------------ share actions

/// `port_expose` / `share_port share`: refuse forbidden or idle ports, start
/// the proxy, point tailscale at it. Returns `https://<MagicDNS>:<p>`.
pub async fn share(port: u16) -> Result<String, String> {
    let _guard = SHARE_LOCK.lock().await;
    tokio::task::spawn_blocking(move || crate::tailscale::check_shareable(port)).await.map_err(|e| e.to_string())??;
    let (proxy, started) = ensure(port).await?;
    let result = tokio::task::spawn_blocking(move || crate::tailscale::expose_via_proxy(port, proxy)).await.map_err(|e| e.to_string())?;
    // only undo a proxy this call started: an existing one still serves a
    // working share whose tailscale entry points at it
    if result.is_err() && started {
        stop(port);
    }
    if started && result.is_ok() {
        tokio::spawn(watch_listener(port, proxy));
    }
    result
}

// Serialize changes to Tailscale with cleanup. Only retire a mapping still
// owned by this exact proxy. A port number alone never identifies a process.
static SHARE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn watch_listener(target: u16, proxy: u16) {
    let mut misses = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        if running().get(&proxy) != Some(&target) {
            return;
        }
        match tokio::time::timeout(std::time::Duration::from_secs(2),
            tokio::net::TcpStream::connect(("127.0.0.1", target))).await {
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => misses += 1,
            _ => misses = 0,
        }
        if misses < 3 {
            continue;
        }
        let _guard = SHARE_LOCK.lock().await;
        if running().get(&proxy) != Some(&target) {
            return;
        }
        match tokio::task::spawn_blocking(move || crate::tailscale::retire_proxy(target, proxy)).await {
            Ok(Ok(true)) => {
                stop(target);
                return;
            }
            _ => misses = 0,
        }
    }
}

/// `share_port stop`: turn off the tailscale entries and the proxy.
pub async fn unshare(port: u16) -> Result<Vec<u16>, String> {
    let _guard = SHARE_LOCK.lock().await;
    let proxies = running();
    let r = tokio::task::spawn_blocking(move || crate::tailscale::unshare_local_port(port, &proxies)).await.map_err(|e| e.to_string())?;
    if r.is_ok() {
        stop(port);
    }
    r
}

/// `share_port list`: (https port, local port), proxies resolved to targets.
pub async fn list() -> Result<Vec<(u16, u16)>, String> {
    let proxies = running();
    tokio::task::spawn_blocking(move || crate::tailscale::list_local_shares(&proxies)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_and_location_rewrites() {
        let pub_host = "deck.tail1.ts.net:5199";
        assert_eq!(to_local("https://deck.tail1.ts.net:5199", pub_host, 5199).as_deref(), Some("http://localhost:5199"));
        assert_eq!(to_local("https://deck.tail1.ts.net:5199/a?b", pub_host, 5199).as_deref(), Some("http://localhost:5199/a?b"));
        assert_eq!(to_local("https://evil.example", pub_host, 5199), None);
        assert_eq!(to_public("http://localhost:5199/login", pub_host, 5199).as_deref(), Some("https://deck.tail1.ts.net:5199/login"));
        assert_eq!(to_public("http://127.0.0.1:5199", pub_host, 5199).as_deref(), Some("https://deck.tail1.ts.net:5199"));
        assert_eq!(to_public("http://localhost:51990/x", pub_host, 5199), None);
        assert_eq!(to_public("https://other.example/", pub_host, 5199), None);
    }

    #[test]
    fn request_head_looks_local() {
        let mut h = hyper::HeaderMap::new();
        h.insert(HOST, HeaderValue::from_static("deck.tail1.ts.net:5199"));
        h.insert(ORIGIN, HeaderValue::from_static("https://deck.tail1.ts.net:5199"));
        h.insert(REFERER, HeaderValue::from_static("https://deck.tail1.ts.net:5199/p"));
        assert_eq!(rewrite_request(&mut h, 5199), "deck.tail1.ts.net:5199");
        assert_eq!(h[HOST], "localhost:5199");
        assert_eq!(h[ORIGIN], "http://localhost:5199");
        assert_eq!(h[REFERER], "http://localhost:5199/p");
    }

    /// End to end: a host-checking upstream sees `localhost:<port>` and the
    /// response comes back; a websocket-style upgrade is spliced both ways.
    #[tokio::test]
    async fn proxies_http_and_upgrades_as_localhost() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = up.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = up.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap();
                    let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    let host_ok = head.contains(&format!("host: localhost:{target}"));
                    if head.contains("upgrade: websocket") {
                        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\r\n").await.unwrap();
                        let n = s.read(&mut buf).await.unwrap();
                        let echo = [b"echo:".as_slice(), &buf[..n]].concat();
                        s.write_all(&echo).await.unwrap();
                    } else {
                        let body = if host_ok { "allowed" } else { "Blocked request" };
                        let resp = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                        s.write_all(resp.as_bytes()).await.unwrap();
                    }
                });
            }
        });

        let (proxy, started) = ensure(target).await.unwrap();
        assert!(started);
        assert_eq!(ensure(target).await.unwrap(), (proxy, false), "reused");
        assert_eq!(running().get(&proxy), Some(&target));

        let mut c = tokio::net::TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
        c.write_all(b"GET / HTTP/1.1\r\nhost: deck.tail1.ts.net:5199\r\nconnection: close\r\n\r\n").await.unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        assert!(out.ends_with("allowed"), "{out}");

        let mut c = tokio::net::TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
        c.write_all(b"GET /hmr HTTP/1.1\r\nhost: deck.tail1.ts.net:5199\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\r\n").await.unwrap();
        let mut buf = vec![0u8; 1024];
        let n = c.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 101"));
        c.write_all(b"ping").await.unwrap();
        let n = c.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"echo:ping");

        stop(target);
        assert!(!running().contains_key(&proxy));
    }
}
