// Why an engine CLI died in the middle of a turn, in words the user can act
// on. A low-memory killer (earlyoom on SteamOS, the kernel's OOM killer) ends
// the biggest process, which is often the agent itself: Vicuna used to show
// "exited unexpectedly" for a few seconds and save nothing, so the turn just
// looked like the model had stopped.

use tokio::process::Child;

/// Memory in MB right after the exit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

impl Memory {
    /// Nearly full even though the dead process has already given its share
    /// back: little RAM left and no swap to fall back on.
    fn low(&self) -> bool {
        self.available * 100 <= self.total * 15 && self.swap_free * 100 <= self.swap_total * 10
    }

    fn describe(&self) -> String {
        let swap = if self.swap_total > 0 { ", swap full" } else { "" };
        format!("{} MB of {} MB available{swap}", self.available, self.total)
    }
}

fn parse_meminfo(text: &str) -> Option<Memory> {
    let mb = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kb| kb / 1024)
    };
    Some(Memory {
        total: mb("MemTotal")?,
        available: mb("MemAvailable")?,
        swap_total: mb("SwapTotal").unwrap_or(0),
        swap_free: mb("SwapFree").unwrap_or(0),
    })
}

/// None where /proc/meminfo doesn't exist (macOS, Windows).
pub fn memory() -> Option<Memory> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

const HOW_TO_CONTINUE: &str = "Close apps or leftover processes you don't need, then send a message to continue.";

fn explain(name: &str, signal: Option<i32>, mem: Option<Memory>) -> Option<String> {
    let low = mem.filter(Memory::low);
    let signal = match signal {
        Some(9) => Some("SIGKILL"),
        Some(15) => Some("SIGTERM"),
        _ => None,
    };
    match (signal, low) {
        (Some(_), Some(m)) => Some(format!(
            "{name} was killed, most likely because the computer ran out of memory ({}). {HOW_TO_CONTINUE}", m.describe())),
        (Some("SIGKILL"), None) => Some(format!(
            "{name} was killed by the system (SIGKILL), which usually means the computer ran out of memory. Send a message to continue.")),
        (Some(s), None) => Some(format!("{name} was stopped from outside Vicuna ({s}). Send a message to continue.")),
        (None, Some(m)) => Some(format!(
            "{name} exited while the computer was almost out of memory ({}). {HOW_TO_CONTINUE}", m.describe())),
        (None, None) => None,
    }
}

/// The reason `child` (whose output just ended) is gone, when it was killed or
/// memory ran out; None = nothing known, use the CLI's own error output.
pub async fn reason(name: &str, child: &mut Child) -> Option<String> {
    let mem = memory();
    let status = tokio::time::timeout(std::time::Duration::from_secs(1), child.wait()).await.ok().and_then(Result::ok);
    #[cfg(unix)]
    let signal = status.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s));
    #[cfg(not(unix))]
    let signal = status.and(None);
    explain(name, signal, mem)
}

/// Same for a process whose exit status isn't at hand (warm ACP agents).
pub fn memory_reason(name: &str) -> Option<String> {
    explain(name, None, memory())
}

/// Room to start the agent again without the killer firing straight away.
pub fn enough_memory_to_resume() -> bool {
    memory().is_none_or(|m| m.available + m.swap_free >= 1000)
}

/// Prompt for the one automatic resume after the engine died mid-turn.
pub const RESUME_PROMPT: &str = "[Vicuna] Your process was killed in the middle of the previous step and has been restarted. The last command may have run only partly, and servers it started may be gone: check the current state first, then carry on with the user's latest request. If the computer is short of memory, avoid heavy processes.";

/// Blockquote for the reply, so the reason stays in the chat.
pub fn note(message: &str) -> String {
    let mut text: String = message.trim().chars().take(1200).collect();
    if text.len() < message.trim().len() {
        text.push('…');
    }
    let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!("\n\n> ⚠️ {}\n\n", text.lines().collect::<Vec<_>>().join("\n> "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECK: &str = "MemTotal: 15153152 kB\nMemFree: 200000 kB\nMemAvailable: 1528832 kB\nSwapTotal: 8624128 kB\nSwapFree: 0 kB\n";

    #[test]
    fn names_low_memory_only_when_memory_is_low() {
        let low = parse_meminfo(DECK).unwrap();
        assert_eq!((low.total, low.available, low.swap_free), (14798, 1493, 0));
        assert!(explain("Codex", Some(9), Some(low)).unwrap().contains("ran out of memory (1493 MB of 14798 MB available, swap full)"));
        assert!(explain("Codex", None, Some(low)).unwrap().contains("almost out of memory"));
        let fine = Memory { available: 9000, swap_free: 8000, ..low };
        assert!(explain("Codex", Some(15), Some(fine)).unwrap().contains("SIGTERM"));
        assert!(!explain("Codex", Some(15), Some(fine)).unwrap().contains("memory"));
        assert_eq!(explain("Codex", None, Some(fine)), None);
        assert_eq!(explain("Codex", None, None), None);
        // free swap left: not out of memory yet
        assert_eq!(explain("Codex", None, Some(Memory { swap_free: 4000, ..low })), None);
    }

    #[test]
    fn note_is_one_escaped_quote() {
        assert_eq!(note("a <b>\nc"), "\n\n> ⚠️ a &lt;b&gt;\n> c\n\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_killed_child_is_reported_as_killed() {
        let mut c = tokio::process::Command::new("sleep").arg("30").spawn().unwrap();
        c.start_kill().unwrap();
        assert!(reason("Codex", &mut c).await.unwrap().starts_with("Codex was killed"));
    }
}
