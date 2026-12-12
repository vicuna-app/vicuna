// `vicuna` CLI helpers: Tailscale exposure, the background service, and
// `open_url` (used by `vicuna web`).

use std::path::{Path, PathBuf};
use std::process::Command;

fn home() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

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

// ---------------------------------------------------------------- service

const SERVICE_NAME: &str = "vicuna";
const LAUNCHD_LABEL: &str = "com.vicuna.server";

fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn systemd_unit(exe: &Path, serve_args: &[String]) -> String {
    let mut cmd = vec![shell_quote(&exe.to_string_lossy()), "serve".to_string()];
    cmd.extend(serve_args.iter().map(|a| shell_quote(a)));
    format!(
        "[Unit]\nDescription=Vicuna server (vicuna serve)\nAfter=network-online.target\n\n[Service]\nExecStart={}\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n",
        cmd.join(" ")
    )
}

pub fn launchd_plist(exe: &Path, serve_args: &[String], log: &Path) -> String {
    let mut args = vec![exe.to_string_lossy().to_string(), "serve".to_string()];
    args.extend(serve_args.iter().cloned());
    let items: String = args.iter().map(|a| format!("    <string>{}</string>\n", xml_escape(a))).collect();
    let log = xml_escape(&log.to_string_lossy());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{LAUNCHD_LABEL}</string>\n  <key>ProgramArguments</key>\n  <array>\n{items}  </array>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><true/>\n  <key>StandardOutPath</key><string>{log}</string>\n  <key>StandardErrorPath</key><string>{log}</string>\n</dict>\n</plist>\n"
    )
}

/// Install + start `vicuna serve <args>` as a per-user service that survives
/// logout/reboot: a systemd user unit (Linux) or a launchd agent (macOS).
pub fn install_service(serve_args: &[String]) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    if cfg!(target_os = "macos") {
        let dir = home().join("Library/LaunchAgents");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let plist = dir.join(format!("{LAUNCHD_LABEL}.plist"));
        let log = home().join("Library/Logs/vicuna-server.log");
        std::fs::write(&plist, launchd_plist(&exe, serve_args, &log)).map_err(|e| e.to_string())?;
        let uid = run_ok(Command::new("id").arg("-u"))?.trim().to_string();
        let domain = format!("gui/{uid}");
        let _ = Command::new("launchctl").args(["bootout", &format!("{domain}/{LAUNCHD_LABEL}")]).output();
        run_ok(Command::new("launchctl").args(["bootstrap", &domain, &plist.to_string_lossy()]))?;
        Ok(format!("Installed {} (log: {}).", plist.display(), log.display()))
    } else if cfg!(target_os = "linux") {
        let dir = home().join(".config/systemd/user");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let unit = dir.join(format!("{SERVICE_NAME}.service"));
        std::fs::write(&unit, systemd_unit(&exe, serve_args)).map_err(|e| e.to_string())?;
        run_ok(Command::new("systemctl").args(["--user", "daemon-reload"]))
            .map_err(|e| format!("systemctl --user failed ({e}). In a container, run the service on the host instead."))?;
        run_ok(Command::new("systemctl").args(["--user", "enable", "--now", SERVICE_NAME]))?;
        let mut msg = format!("Installed {} and started it (logs: journalctl --user -u {SERVICE_NAME} -f).", unit.display());
        let user = std::env::var("USER").unwrap_or_default();
        let linger = run_ok(Command::new("loginctl").args(["show-user", &user, "-p", "Linger"])).unwrap_or_default();
        if !linger.contains("Linger=yes") {
            msg.push_str(&format!("\nTo keep it running after you log out: sudo loginctl enable-linger {user}"));
        }
        Ok(msg)
    } else {
        Err("install-service supports Linux (systemd) and macOS (launchd).".into())
    }
}

pub fn uninstall_service() -> Result<String, String> {
    if cfg!(target_os = "macos") {
        let plist = home().join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"));
        let uid = run_ok(Command::new("id").arg("-u"))?.trim().to_string();
        let _ = Command::new("launchctl").args(["bootout", &format!("gui/{uid}/{LAUNCHD_LABEL}")]).output();
        let _ = std::fs::remove_file(&plist);
        Ok(format!("Removed {}.", plist.display()))
    } else if cfg!(target_os = "linux") {
        let _ = Command::new("systemctl").args(["--user", "disable", "--now", SERVICE_NAME]).output();
        let unit = home().join(format!(".config/systemd/user/{SERVICE_NAME}.service"));
        let _ = std::fs::remove_file(&unit);
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
        Ok(format!("Removed {}.", unit.display()))
    } else {
        Err("uninstall-service supports Linux (systemd) and macOS (launchd).".into())
    }
}

// ---------------------------------------------------------------- open url

/// Hand a URL to the OS (default browser / registered app).
pub fn open_url(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    run_ok(&mut cmd).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_files_quote_and_escape() {
        let unit = systemd_unit(Path::new("/home/me/.local/bin/vicuna"), &["--port".into(), "7421".into(), "--tailscale".into()]);
        assert!(unit.contains("ExecStart=/home/me/.local/bin/vicuna serve --port 7421 --tailscale"));
        let unit2 = systemd_unit(Path::new("/opt/my apps/vicuna"), &[]);
        assert!(unit2.contains("ExecStart='/opt/my apps/vicuna' serve"));
        let plist = launchd_plist(Path::new("/Users/me/bin/vicuna"), &["--tailscale".into()], Path::new("/tmp/v&.log"));
        assert!(plist.contains("<string>serve</string>") && plist.contains("<string>--tailscale</string>"));
        assert!(plist.contains("/tmp/v&amp;.log"));
    }
}
