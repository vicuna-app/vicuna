//! "Low quality" playback: a small H.264 version of a workspace video, made
//! while it is watched, for links too slow for the original.
//!
//! Served as HLS under the file's media link (`/media/<token>/low/…`). The
//! playlist is computed from the duration, so seeking works before anything is
//! encoded. Asking for a segment starts one ffmpeg there; it runs on ahead of
//! the viewer, stops `AHEAD` segments in front (or when nobody asks for
//! `IDLE`), and starts again where it is needed. Segments far from the viewer
//! are deleted, so disk use stays small however long the video is.

use super::lb_http::{BoxBody, full_body};
use hyper::Response;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};

/// Segment length in seconds.
const SEG: u64 = 4;
/// Pause encoding this many segments past the last one asked for.
const AHEAD: u64 = 15;
/// Segments kept behind the viewer (a short rewind needs no new encode).
const BEHIND: u64 = 8;
/// A request this close to the encoder's position waits instead of seeking it.
const NEAR: u64 = 4;
const IDLE: Duration = Duration::from_secs(45);
const SEG_WAIT: Duration = Duration::from_secs(25);
/// Encoders running at once, over all viewers.
const MAX_RUNNING: usize = 3;

const CPU_ENCODER: usize = 0;
/// (name, options before `-i`, filter suffix, encoder options). The CPU one is
/// first but tried last (`encoder`).
const ENCODERS: &[(&str, &[&str], &str, &[&str])] = &[
    ("libx264", &[], ",format=yuv420p",
     &["-c:v", "libx264", "-preset", "veryfast", "-threads", "2", "-crf", "27", "-maxrate", "1800k", "-bufsize", "3600k"]),
    #[cfg(target_os = "macos")]
    ("h264_videotoolbox", &[], ",format=yuv420p",
     &["-c:v", "h264_videotoolbox", "-b:v", "1600k", "-maxrate", "1800k", "-bufsize", "3600k"]),
    #[cfg(not(target_os = "macos"))]
    ("h264_nvenc", &[], ",format=yuv420p",
     &["-c:v", "h264_nvenc", "-forced-idr", "1", "-b:v", "1600k", "-maxrate", "1800k", "-bufsize", "3600k"]),
    #[cfg(target_os = "linux")]
    ("h264_vaapi", &["-vaapi_device", "/dev/dri/renderD128"], ",format=nv12,hwupload",
     &["-c:v", "h264_vaapi", "-b:v", "1600k", "-maxrate", "1800k", "-bufsize", "3600k"]),
];

#[derive(Default)]
struct Enc {
    child: Option<Child>,
    /// First segment this run makes, and the first one not finished yet.
    start: u64,
    next: u64,
    encoder: usize,
    /// The run ended by itself without an error: nothing follows `next`.
    ended: bool,
    failures: u32,
}

struct Low {
    src: PathBuf,
    dir: PathBuf,
    secs: f64,
    enc: tokio::sync::Mutex<Enc>,
    /// Newest request number: only that one may move the encoder, so a stale
    /// request from before a seek can't drag it back.
    newest: AtomicU64,
    /// (segment, when) of the last request.
    asked: Mutex<(u64, Instant)>,
    watching: AtomicBool,
}

fn lows() -> &'static Mutex<HashMap<String, Arc<Low>>> {
    static LOWS: OnceLock<Mutex<HashMap<String, Arc<Low>>>> = OnceLock::new();
    LOWS.get_or_init(Default::default)
}

fn work_dir() -> PathBuf {
    std::env::temp_dir().join(format!("vicuna-media-low-{}", std::process::id()))
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let paths = [crate::exe_resolve::child_path(None)];
    let extra = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    crate::exe_resolve::candidates(&[&exe], &paths, &extra).into_iter().next()
}

/// (ffmpeg, ffprobe). Looked up again until found, so installing it needs no restart.
fn tools() -> Option<(PathBuf, PathBuf)> {
    static TOOLS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    if let Some(t) = TOOLS.get() {
        return Some(t.clone());
    }
    let t = (find_tool("ffmpeg")?, find_tool("ffprobe")?);
    Some(TOOLS.get_or_init(|| t).clone())
}

pub fn available() -> bool {
    tools().is_some()
}

fn command(bin: &Path) -> Command {
    let mut c = Command::new(bin);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// ffmpeg doesn't take Windows' `\\?\` paths everywhere.
fn plain_path(p: &Path) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC") => PathBuf::from(s),
        _ => p.to_path_buf(),
    }
}

async fn duration(ffprobe: &Path, src: &Path) -> Option<f64> {
    let mut c = command(ffprobe);
    c.args(["-v", "error", "-protocol_whitelist", "file", "-select_streams", "V:0"])
        .args(["-show_entries", "stream=duration:format=duration", "-of", "json"])
        .arg(src)
        .stdout(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(20), c.output()).await.ok()?.ok()?;
    parse_duration(&out.stdout)
}

/// The picture's own length when known (sound can run longer), else the file's.
fn parse_duration(json: &[u8]) -> Option<f64> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let num = |p: &str| v.pointer(p)?.as_str()?.parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0);
    v.pointer("/streams/0")?; // no picture at all
    num("/streams/0/duration").or_else(|| num("/format/duration"))
}

/// Number of segments; a sliver at the end is left out, since the encoder may
/// not produce it.
fn segments(secs: f64) -> u64 {
    let n = (secs / SEG as f64).floor() as u64;
    let rest = secs - (n * SEG) as f64;
    if rest > 0.25 || n == 0 { n + 1 } else { n }
}

fn playlist(secs: f64) -> String {
    let n = segments(secs);
    let mut s = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n",
        SEG + 1
    );
    for i in 0..n {
        let len = if i + 1 == n { secs - (i * SEG) as f64 } else { SEG as f64 };
        s.push_str(&format!("#EXTINF:{len:.3},\n{i}.ts\n"));
    }
    s.push_str("#EXT-X-ENDLIST\n");
    s
}

fn encode_args(encoder: usize, start: u64, src: &Path, dir: &Path) -> Vec<std::ffi::OsString> {
    let (_, pre, suffix, enc) = ENCODERS[encoder];
    let at = (start * SEG).to_string();
    let mut a: Vec<std::ffi::OsString> = ["-v", "error", "-nostdin", "-y"].map(Into::into).to_vec();
    let mut add = |xs: &[&str]| a.extend(xs.iter().map(|x| std::ffi::OsString::from(*x)));
    add(pre);
    add(&["-protocol_whitelist", "file", "-ss", &at, "-i"]);
    a.push(src.into());
    let mut add = |xs: &[&str]| a.extend(xs.iter().map(|x| std::ffi::OsString::from(*x)));
    let vf = format!(
        "fps='min(30,source_fps)',scale='min(1280,iw)':'min(720,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1{suffix}"
    );
    add(&["-map", "0:V:0", "-map", "0:a:0?", "-sn", "-dn", "-vf", &vf]);
    add(enc);
    let keys = format!("expr:gte(t,n_forced*{SEG})");
    add(&["-force_key_frames", &keys, "-c:a", "aac", "-ac", "2", "-b:a", "96k", "-ar", "48000"]);
    add(&["-output_ts_offset", &at, "-f", "hls", "-hls_time", &SEG.to_string(), "-hls_list_size", "2"]);
    add(&["-hls_flags", "temp_file", "-start_number", &start.to_string(), "-hls_segment_filename"]);
    a.push(dir.join("%d.ts").into());
    a.push(dir.join("ffmpeg.m3u8").into());
    a
}

/// Set once a hardware encoder that passed the probe failed on a real file.
static CPU_ONLY: AtomicBool = AtomicBool::new(false);

/// The first hardware encoder that really encodes here (being listed by ffmpeg
/// says nothing about the machine), else the CPU one.
async fn encoder(ffmpeg: &Path) -> usize {
    static PICK: tokio::sync::OnceCell<usize> = tokio::sync::OnceCell::const_new();
    if CPU_ONLY.load(Ordering::Relaxed) {
        return CPU_ENCODER;
    }
    *PICK
        .get_or_init(|| async {
            for (i, (_, pre, suffix, enc)) in ENCODERS.iter().enumerate().skip(1) {
                let mut c = command(ffmpeg);
                c.args(["-v", "error", "-nostdin"])
                    .args(*pre)
                    .args(["-f", "lavfi", "-i", "color=s=640x360:d=0.5", "-vf"])
                    .arg(suffix.trim_start_matches(','))
                    .args(*enc)
                    .args(["-f", "null", "-"]);
                let r = tokio::time::timeout(Duration::from_secs(8), c.status()).await;
                if matches!(r, Ok(Ok(s)) if s.success()) {
                    return i;
                }
            }
            CPU_ENCODER
        })
        .await
}

/// Pick the encoder ahead of time (once per server), so the first switch to low
/// quality doesn't wait for the probe.
pub fn warm_up() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let (Some((ffmpeg, _)), Ok(rt)) = (tools(), tokio::runtime::Handle::try_current()) else { return };
    ONCE.call_once(|| {
        rt.spawn(async move { encoder(&ffmpeg).await });
    });
}

async fn stop(e: &mut Enc) {
    if let Some(mut c) = e.child.take() {
        let _ = c.kill().await;
    }
}

impl Low {
    fn seg(&self, n: u64) -> PathBuf {
        self.dir.join(format!("{n}.ts"))
    }

    fn asked(&self) -> (u64, Instant) {
        *self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Note how far the encoder got and whether it finished.
    fn update(&self, e: &mut Enc) {
        // exit first: segments it wrote just before exiting are then counted
        let exit = e.child.as_mut().and_then(|c| c.try_wait().ok().flatten());
        while self.seg(e.next).exists() {
            e.next += 1;
        }
        let Some(status) = exit else { return };
        e.child = None;
        if status.success() {
            e.ended = true;
        } else if e.encoder != CPU_ENCODER {
            CPU_ONLY.store(true, Ordering::Relaxed);
        } else {
            e.failures += 1;
        }
    }

    async fn start_at(&self, e: &mut Enc, n: u64) -> Result<(), String> {
        stop(e).await;
        let (ffmpeg, _) = tools().ok_or("ffmpeg not found")?;
        std::fs::create_dir_all(&self.dir).map_err(|x| x.to_string())?;
        let encoder = encoder(&ffmpeg).await;
        let child = command(&ffmpeg).args(encode_args(encoder, n, &self.src, &self.dir)).spawn().map_err(|x| x.to_string())?;
        *e = Enc { child: Some(child), start: n, next: n, encoder, ended: false, failures: e.failures };
        Ok(())
    }

    /// Bytes of segment `n`, encoding from there when needed.
    async fn segment(self: &Arc<Self>, n: u64) -> Result<Vec<u8>, (u16, &'static str)> {
        let me = self.newest.fetch_add(1, Ordering::SeqCst) + 1;
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = (n, Instant::now());
        self.watch();
        let until = Instant::now() + SEG_WAIT;
        loop {
            if let Ok(b) = tokio::fs::read(self.seg(n)).await {
                return Ok(b);
            }
            let mut e = self.enc.lock().await;
            self.update(&mut e);
            if !self.seg(n).exists() {
                if e.failures >= 2 {
                    return Err((500, "ffmpeg could not convert this video"));
                }
                if e.ended && n >= e.start && n >= e.next {
                    return Err((404, "past the end"));
                }
                let coming = e.child.is_some() && n >= e.start && n <= e.next + NEAR && n >= e.next;
                if !coming && self.newest.load(Ordering::SeqCst) == me {
                    make_room(self).await;
                    self.start_at(&mut e, n).await.map_err(|_| (500, "could not start ffmpeg"))?;
                }
            }
            drop(e);
            if Instant::now() > until {
                return Err((504, "converting took too long"));
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    /// One background task per watched video: stops the encoder when it is far
    /// enough ahead or nobody watches, and deletes segments out of reach.
    fn watch(self: &Arc<Self>) {
        if self.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let low = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let mut e = low.enc.lock().await;
                low.update(&mut e);
                let (at, when) = low.asked();
                if when.elapsed() > IDLE {
                    stop(&mut e).await;
                    *e = Enc::default();
                    let _ = tokio::fs::remove_dir_all(&low.dir).await;
                    low.watching.store(false, Ordering::SeqCst);
                    return;
                }
                if e.child.is_some() && e.next > at + AHEAD {
                    stop(&mut e).await;
                }
                low.trim(at);
            }
        });
    }

    fn trim(&self, at: u64) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        for f in rd.flatten() {
            let n = f.file_name().to_str().and_then(|s| s.strip_suffix(".ts")).and_then(|s| s.parse::<u64>().ok());
            if n.is_some_and(|n| n + BEHIND < at || n > at + AHEAD * 2) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

/// Stop the longest unwatched encoder when too many run; it starts again when
/// its viewer needs more.
async fn make_room(me: &Arc<Low>) {
    let all: Vec<Arc<Low>> = lows().lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
    let mut running = Vec::new();
    for l in all.iter().filter(|l| !Arc::ptr_eq(l, me)) {
        // try_lock: two videos starting at once must not wait for each other
        if let Ok(e) = l.enc.try_lock() {
            if e.child.is_some() {
                running.push((l.asked().1, l, e));
            }
        }
    }
    running.sort_by_key(|r| r.0);
    let extra = (running.len() + 1).saturating_sub(MAX_RUNNING);
    for (_, _, e) in running.iter_mut().take(extra) {
        stop(e).await;
    }
}

fn text(status: u16, kind: &'static str, body: impl Into<bytes::Bytes>) -> Response<BoxBody> {
    let body: bytes::Bytes = body.into();
    Response::builder()
        .status(status)
        .header("Content-Type", kind)
        .header("Content-Length", body.len())
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        // hls.js fetches these; the random link is the secret, not the origin
        .header("Access-Control-Allow-Origin", "*")
        .body(full_body(body))
        .unwrap()
}

const PLAIN: &str = "text/plain; charset=utf-8";

/// GET `/media/<token>/low/index.m3u8` and `/media/<token>/low/<n>.ts`
/// (`src` = the file the token stands for).
pub async fn serve(token: &str, src: &Path, name: &str) -> Response<BoxBody> {
    let known = lows().lock().unwrap_or_else(|e| e.into_inner()).get(token).cloned();
    let low = match known {
        Some(l) => l,
        None => {
            let Some((_, ffprobe)) = tools() else { return text(501, PLAIN, "ffmpeg not found") };
            let src = plain_path(src);
            let Some(secs) = duration(&ffprobe, &src).await else {
                return text(422, PLAIN, "could not read this video's length");
            };
            let low = Arc::new(Low {
                src,
                dir: work_dir().join(token),
                secs,
                enc: Default::default(),
                newest: AtomicU64::new(0),
                asked: Mutex::new((0, Instant::now())),
                watching: AtomicBool::new(false),
            });
            let mut map = lows().lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|t, l| l.watching.load(Ordering::SeqCst) || super::media::is_live(t));
            map.entry(token.to_string()).or_insert(low).clone()
        }
    };
    if name == "index.m3u8" {
        return text(200, "application/vnd.apple.mpegurl", playlist(low.secs));
    }
    let n = name.strip_suffix(".ts").and_then(|n| n.parse::<u64>().ok()).filter(|n| *n < segments(low.secs));
    let Some(n) = n else { return text(404, PLAIN, "not found") };
    match low.segment(n).await {
        Ok(b) => text(200, "video/mp2t", b),
        Err((status, msg)) => text(status, PLAIN, msg),
    }
}

/// Stop every encoder and delete the segments (server shutdown).
pub fn shutdown() {
    let all: Vec<_> = lows().lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, l)| l).collect();
    if all.is_empty() {
        return;
    }
    for l in &all {
        if let Ok(mut e) = l.enc.try_lock() {
            if let Some(c) = e.child.as_mut() {
                let _ = c.start_kill();
            }
        }
    }
    let _ = std::fs::remove_dir_all(work_dir());
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[test]
    fn playlist_covers_the_video() {
        assert_eq!((segments(0.1), segments(8.0), segments(8.2), segments(9.0)), (1, 2, 2, 3));
        let p = playlist(9.5);
        assert!(p.contains("#EXTINF:4.000,\n0.ts\n#EXTINF:4.000,\n1.ts\n#EXTINF:1.500,\n2.ts\n#EXT-X-ENDLIST"), "{p}");
    }

    #[test]
    fn duration_prefers_the_picture() {
        let d = |s: &str| parse_duration(s.as_bytes());
        assert_eq!(d(r#"{"streams":[{"duration":"9.5"}],"format":{"duration":"12"}}"#), Some(9.5));
        assert_eq!(d(r#"{"streams":[{}],"format":{"duration":"12"}}"#), Some(12.0)); // mkv
        assert_eq!(d(r#"{"streams":[{}],"format":{}}"#), None);
        assert_eq!(d(r#"{"streams":[],"format":{"duration":"12"}}"#), None);
    }

    /// Real ffmpeg; skipped where it isn't installed.
    #[tokio::test]
    async fn encodes_the_segment_asked_for() {
        let Some((ffmpeg, ffprobe)) = tools() else { return eprintln!("skipped: no ffmpeg") };
        let base = std::env::temp_dir().join(format!("vicuna-low-test-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        // AVI on purpose: browsers can't play the original
        let src = base.join("a b.avi");
        let ok = command(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=321x201:d=21:r=10", "-f", "lavfi", "-i", "sine=d=21"])
            .args(["-c:v", "mjpeg", "-c:a", "pcm_s16le"])
            .arg(&src)
            .status()
            .await
            .unwrap();
        assert!(ok.success());
        let token = format!("test{}", std::process::id());
        let get = async |name: &str| {
            let r = serve(&token, &src, name).await;
            (r.status().as_u16(), r.into_body().collect().await.unwrap().to_bytes())
        };
        let (st, list) = get("index.m3u8").await;
        assert_eq!(st, 200);
        assert_eq!(String::from_utf8_lossy(&list).matches(".ts").count(), 6);
        // jump to the end first, then back: each starts at the right time
        for n in [4u64, 0, 1, 5] {
            let (st, seg) = get(&format!("{n}.ts")).await;
            assert_eq!(st, 200, "{n}");
            let f = base.join("seg.ts");
            std::fs::write(&f, &seg).unwrap();
            let out = command(&ffprobe)
                .args(["-v", "error", "-select_streams", "v", "-show_entries", "stream=codec_name,width,height,start_time", "-of", "csv=p=0"])
                .arg(&f)
                .stdout(Stdio::piped())
                .output()
                .await
                .unwrap();
            let out = String::from_utf8_lossy(&out.stdout).to_string();
            let got: Vec<&str> = out.lines().next().unwrap().split(',').collect();
            assert_eq!(got[..3], ["h264", "320", "200"], "{n}: {out}");
            let at: f64 = got[3].parse().unwrap();
            // MPEG-TS starts at ~1.4 s
            assert!((at - 1.4 - (n * SEG) as f64).abs() < 0.3, "segment {n} starts at {at}");
        }
        for bad in ["6.ts", "x.ts", "../a.ts", "ffmpeg.m3u8"] {
            assert_eq!(get(bad).await.0, 404, "{bad}");
        }
        shutdown();
        assert!(!work_dir().exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
