//! Streams workspace video/audio files to the in-app viewer.
//!
//! A `<video>` element can't send the bearer token, so the authed
//! `work_media_link` action mints a random link for ONE file
//! (`/media/<token>/file.<ext>`), kept in memory only. The route serves just
//! that file, honors `Range` (seeking), and reads from disk in small pieces as
//! the client consumes them, so memory stays flat whatever the file size.
//! Nothing is transcoded: the viewer plays what its browser can decode.

use super::lb_http::{BoxBody, full_body};
use http_body_util::{BodyExt, StreamBody};
use hyper::{Method, Response, body::Frame, header};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const CHUNK: usize = 256 * 1024;
/// A link dies after this long without a request.
const IDLE: Duration = Duration::from_secs(12 * 3600);
const MAX_LINKS: usize = 256;

struct Link {
    path: PathBuf,
    mime: &'static str,
    used: Instant,
}

fn links() -> &'static Mutex<HashMap<String, Link>> {
    static LINKS: OnceLock<Mutex<HashMap<String, Link>>> = OnceLock::new();
    LINKS.get_or_init(Default::default)
}

/// Keep in sync with `mediaKind` in src/lib/editorModel.ts.
/// (`.ts` is left out on purpose: that's TypeScript here.)
pub fn media_mime(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "3gp" => "video/3gpp",
        "avi" => "video/x-msvideo",
        "mpg" | "mpeg" => "video/mpeg",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        _ => return None,
    })
}

/// Mint a link for a workspace media file (same path rules as images).
pub fn link(root: &str, path: &str) -> Result<serde_json::Value, String> {
    let canon = crate::work_fs::work_canonical_root(root.trim())?;
    let full = crate::work_fs::work_join_allow_temp(&canon, path)?;
    let full = std::fs::canonicalize(&full).map_err(|_| "file not found".to_string())?;
    let meta = std::fs::metadata(&full).map_err(|_| "file not found".to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mime = media_mime(&ext).ok_or("not a video or audio file")?;
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|e| format!("no randomness: {e}"))?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let mut map = links().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, l| l.used.elapsed() < IDLE);
    while map.len() >= MAX_LINKS {
        let Some(oldest) = map.iter().min_by_key(|(_, l)| l.used).map(|(k, _)| k.clone()) else { break };
        map.remove(&oldest);
    }
    map.insert(token.clone(), Link { path: full, mime, used: Instant::now() });
    // the small version for slow links (null: not a video, or no ffmpeg here)
    let low = (mime.starts_with("video/") && super::media_low::available()).then(|| format!("/media/{token}/low/index.m3u8"));
    if low.is_some() {
        super::media_low::warm_up();
    }
    Ok(serde_json::json!({ "path": format!("/media/{token}/file.{ext}"), "mime": mime, "size": meta.len(), "low": low }))
}

fn lookup(url_path: &str) -> Option<(PathBuf, &'static str)> {
    let token = url_path.strip_prefix("/media/")?.split('/').next()?;
    let mut map = links().lock().unwrap_or_else(|e| e.into_inner());
    if map.get(token)?.used.elapsed() >= IDLE {
        map.remove(token);
        return None;
    }
    let l = map.get_mut(token)?;
    l.used = Instant::now();
    Some((l.path.clone(), l.mime))
}

/// Does this token still stand for a file?
pub fn is_live(token: &str) -> bool {
    links().lock().unwrap_or_else(|e| e.into_inner()).get(token).is_some_and(|l| l.used.elapsed() < IDLE)
}

#[derive(Debug, PartialEq)]
enum Span {
    Full,
    Part(u64, u64), // inclusive
    Unsatisfiable,
}

/// One `bytes=` range. Malformed or multi-part headers are ignored (the whole
/// file is a valid answer to those).
fn parse_range(h: Option<&str>, size: u64) -> Span {
    let Some(spec) = h.and_then(|h| h.trim().strip_prefix("bytes=")) else { return Span::Full };
    let Some((a, b)) = spec.split_once('-') else { return Span::Full };
    let (a, b) = (a.trim(), b.trim());
    let num = |s: &str| s.parse::<u64>().ok();
    let (start, end) = if a.is_empty() {
        let Some(n) = num(b) else { return Span::Full };
        if n == 0 {
            return Span::Unsatisfiable;
        }
        (size.saturating_sub(n), u64::MAX)
    } else {
        let Some(s) = num(a) else { return Span::Full };
        let e = if b.is_empty() { u64::MAX } else {
            let Some(e) = num(b) else { return Span::Full };
            e
        };
        if e < s {
            return Span::Full;
        }
        (s, e)
    };
    if start >= size {
        return Span::Unsatisfiable;
    }
    Span::Part(start, end.min(size - 1))
}

fn plain(status: u16, msg: &'static str) -> Response<BoxBody> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(full_body(msg))
        .unwrap()
}

/// GET/HEAD `/media/<token>/file.<ext>`, or `/media/<token>/low/…` (media_low.rs).
pub async fn serve(method: &Method, url_path: &str, headers: &hyper::HeaderMap) -> Response<BoxBody> {
    let Some((path, mime)) = lookup(url_path) else { return plain(404, "not found") };
    if let Some((token, name)) = url_path.strip_prefix("/media/").and_then(|p| p.split_once("/low/")) {
        return if *method == Method::GET { super::media_low::serve(token, &path, name).await } else { plain(405, "GET only") };
    }
    let Ok(mut file) = tokio::fs::File::open(&path).await else { return plain(404, "not found") };
    let size = match file.metadata().await {
        Ok(m) if m.is_file() => m.len(),
        _ => return plain(404, "not found"),
    };
    let base = || {
        Response::builder()
            .header("Content-Type", mime)
            .header("Accept-Ranges", "bytes")
            .header("Cache-Control", "no-store")
            .header("X-Content-Type-Options", "nosniff")
            .header("Referrer-Policy", "no-referrer")
            .header("Cross-Origin-Resource-Policy", "cross-origin")
    };
    let (status, start, len) = match parse_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()), size) {
        Span::Full => (200, 0, size),
        Span::Part(a, b) => (206, a, b - a + 1),
        Span::Unsatisfiable => {
            return base().status(416).header("Content-Range", format!("bytes */{size}")).body(full_body("")).unwrap();
        }
    };
    let mut resp = base().status(status).header("Content-Length", len);
    if status == 206 {
        resp = resp.header("Content-Range", format!("bytes {start}-{}/{size}", start + len - 1));
    }
    if *method == Method::HEAD {
        return resp.body(full_body("")).unwrap();
    }
    if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return plain(500, "cannot read file");
    }
    // Hyper asks for the next piece only once the socket took the last one, and
    // drops the stream (closing the file) when the client goes away. A read
    // error ends the body short of Content-Length, which aborts the connection.
    let stream = futures_util::stream::unfold((file, len), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let mut buf = vec![0u8; CHUNK.min(left as usize)];
        match file.read(&mut buf).await {
            Ok(n) if n > 0 => {
                buf.truncate(n);
                Some((Ok::<_, reqwest::Error>(Frame::data(bytes::Bytes::from(buf))), (file, left - n as u64)))
            }
            _ => None,
        }
    });
    resp.body(StreamBody::new(stream).boxed_unsync()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_parse() {
        assert_eq!(parse_range(None, 10), Span::Full);
        assert_eq!(parse_range(Some("bytes=0-1"), 10), Span::Part(0, 1));
        assert_eq!(parse_range(Some("bytes=4-"), 10), Span::Part(4, 9));
        assert_eq!(parse_range(Some("bytes=4-99"), 10), Span::Part(4, 9));
        assert_eq!(parse_range(Some("bytes=-3"), 10), Span::Part(7, 9));
        assert_eq!(parse_range(Some("bytes=-99"), 10), Span::Part(0, 9));
        for bad in ["bytes=10-", "bytes=-0"] {
            assert_eq!(parse_range(Some(bad), 10), Span::Unsatisfiable, "{bad}");
        }
        assert_eq!(parse_range(Some("bytes=0-"), 0), Span::Unsatisfiable);
        for ignored in ["bytes=5-2", "bytes=0-1,4-5", "items=0-1", "bytes=x-"] {
            assert_eq!(parse_range(Some(ignored), 10), Span::Full, "{ignored}");
        }
    }

    #[tokio::test]
    async fn serves_ranges_of_the_linked_file_only() {
        let base = std::env::temp_dir().join(format!("vicuna-media-{}", std::process::id()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let data: Vec<u8> = (0..CHUNK * 2 + 77).map(|i| (i % 251) as u8).collect();
        std::fs::write(ws.join("a b.MKV"), &data).unwrap();
        std::fs::write(ws.join("notes.txt"), "x").unwrap();
        let root = ws.to_string_lossy().to_string();

        assert!(link(&root, "notes.txt").is_err());
        assert!(link(&root, "gone.mp4").is_err());
        assert!(link(&root, "../../../etc/passwd").is_err());
        let l = link(&root, "a b.MKV").unwrap();
        assert_eq!(l["mime"], "video/x-matroska");
        assert_eq!(l["size"], data.len());
        let url = l["path"].as_str().unwrap().to_string();

        let get = |range: Option<&str>| {
            let mut h = hyper::HeaderMap::new();
            if let Some(r) = range {
                h.insert(header::RANGE, r.parse().unwrap());
            }
            h
        };
        let r = serve(&Method::GET, &url, &get(None)).await;
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()["accept-ranges"], "bytes");
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes(), data);

        let from = CHUNK - 5;
        let r = serve(&Method::GET, &url, &get(Some(&format!("bytes={from}-{}", from + 99)))).await;
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers()["content-length"], "100");
        assert_eq!(r.headers()["content-range"], format!("bytes {from}-{}/{}", from + 99, data.len()));
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes(), data[from..from + 100]);

        let r = serve(&Method::GET, &url, &get(Some("bytes=99999999-"))).await;
        assert_eq!(r.status(), 416);
        let r = serve(&Method::HEAD, &url, &get(None)).await;
        assert_eq!(r.headers()["content-length"], data.len().to_string());
        assert!(r.into_body().collect().await.unwrap().to_bytes().is_empty());
        assert_eq!(serve(&Method::GET, "/media/00000000000000000000000000000000/file.mkv", &get(None)).await.status(), 404);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
