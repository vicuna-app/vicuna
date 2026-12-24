// "Send after the current step": a message sent mid-turn that neither
// interrupts the running tool call (Send now) nor waits for the whole round
// (the plain queue). The tool finishes, the agent reads the message before its
// next step, and the turn carries on.
//
// The message stays in `TurnState.queue` until the engine is KNOWN to have
// taken it, so a turn that ends first (or a steer the engine refuses) falls
// back to the normal queue: never lost, never sent twice. Only then does
// `deliver` remove it and tell windows (`QueueDrained` = the user bubble
// appears at that point of the thread).
//
// Engines: claude (stream-json `user` line + `command_lifecycle`), codex
// (`turn/steer`), pi (`steer`), and ACP agents that advertise
// `_meta.steering` (opencode, `_session/steering`) do it natively. Other ACP
// agents (fx, agy, plugin harnesses) get `ToolGate`: wait until no tool call
// is running any more, then end the round and prompt again in the same turn.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crate::ipc::Channel;
use crate::work_agent::{emit_ev, TurnState, WorkAgentEvent};
use crate::ChatMessage;

pub type Queued = (String, ChatMessage);

/// Prompt for an engine that already holds the user's message (it was handed
/// over, then the round was cut short): repeating it would send it twice.
pub const CONTINUE_PROMPT: &str = "[Vicuna] The step was interrupted. Act on the user's latest message above now.";

/// Ask for `id` (already queued) to go in after the current step. False: it is
/// no longer queued (taken, removed) or the turn is over.
pub fn request(turn: &Arc<TurnState>, id: &str) -> bool {
    if turn.stop.load(Ordering::Relaxed) || turn.done.load(Ordering::Relaxed) || !is_queued(turn, id) {
        return false;
    }
    // the agent is waiting on the user (a question or an approval card): no
    // command runs that could finish, so the message replaces the answer
    let asking = turn.ask_pending.lock().is_ok_and(|p| p.keys().any(|k| k.starts_with("ask-") || k.starts_with("perm-")));
    if asking && crate::work_agent::agent_send_now(turn, Some(id)) {
        return true;
    }
    let Ok(mut s) = turn.steer.lock() else { return false };
    if !s.iter().any(|x| x == id) {
        s.push(id.to_string());
    }
    true
}

pub fn is_queued(turn: &TurnState, id: &str) -> bool {
    turn.queue.lock().is_ok_and(|q| q.iter().any(|(i, _)| i == id))
}

/// The messages asked for since the last call that are still queued (copies:
/// they leave the queue in `deliver`).
pub(crate) fn take_requests(turn: &TurnState) -> Vec<Queued> {
    let ids = turn.steer.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default();
    if ids.is_empty() {
        return Vec::new();
    }
    let Ok(q) = turn.queue.lock() else { return Vec::new() };
    ids.iter().filter_map(|id| q.iter().find(|(i, _)| i == id).cloned()).collect()
}

/// The engine holds the message and it can't be withdrawn (codex, opencode).
pub(crate) fn set_handed_over(turn: &TurnState, id: &str, on: bool) {
    if let Ok(mut h) = turn.handed_over.lock() {
        h.retain(|x| x != id);
        if on {
            h.push(id.to_string());
        }
    }
}

pub(crate) fn is_handed_over(turn: &TurnState, id: &str) -> bool {
    turn.handed_over.lock().is_ok_and(|h| h.iter().any(|x| x == id))
}

/// Round clock that also survives a split: a steered message closes the reply
/// so far, so its time is shown there and not counted again at the round end.
pub(crate) struct RoundClock {
    started: Instant,
    shown_ms: u64,
}

impl RoundClock {
    pub fn new() -> Self {
        Self { started: Instant::now(), shown_ms: 0 }
    }
    pub fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    /// The part of a whole round's `ms` not shown on an earlier reply yet.
    pub fn rest(&self, ms: u64) -> u64 {
        ms.saturating_sub(self.shown_ms)
    }
}

/// The engine took these messages mid-round: they leave the queue and become
/// user bubbles here, with the reply continuing in a new one.
pub(crate) fn deliver(turn: &TurnState, on_event: &Channel<WorkAgentEvent>, stop: &AtomicBool, items: Vec<Queued>, clock: &mut RoundClock) {
    if items.is_empty() {
        return;
    }
    if let Ok(mut q) = turn.queue.lock() {
        q.retain(|(i, _)| !items.iter().any(|(x, _)| x == i));
    }
    for (id, _) in &items {
        set_handed_over(turn, id, false);
    }
    let now = clock.elapsed_ms();
    emit_ev(on_event, stop, WorkAgentEvent::RoundEnd { gen_ms: clock.rest(now), gen_tps: None, gen_cost: None });
    clock.shown_ms = now;
    let (ids, messages) = items.into_iter().unzip();
    emit_ev(on_event, stop, WorkAgentEvent::QueueDrained { ids, messages });
    emit_ev(on_event, stop, WorkAgentEvent::RoundStart { mode: "continue".into() });
}

/// Take only `ids` out of the queue (the rest keep waiting for the round end).
pub(crate) fn take_only(turn: &TurnState, ids: &[String]) -> Vec<Queued> {
    let Ok(mut q) = turn.queue.lock() else { return Vec::new() };
    let (take, keep) = std::mem::take(&mut *q).into_iter().partition(|(i, _)| ids.contains(i));
    *q = keep;
    take
}

/// Fallback for agents with no way to take a message mid-round: says when it
/// is safe to end the round, i.e. a tool call just finished and none is still
/// running. While the model is only writing there is nothing to protect but
/// also no boundary yet: its next tool call, or the round's own end, comes
/// first and neither cuts a sentence short.
#[derive(Default)]
pub(crate) struct ToolGate {
    was_running: bool,
}

impl ToolGate {
    /// `running` = tool calls started and not finished. True exactly when the
    /// last of them has just ended.
    pub fn all_ended(&mut self, running: usize) -> bool {
        std::mem::replace(&mut self.was_running, running > 0) && running == 0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn msg(t: &str) -> ChatMessage {
        serde_json::from_value(serde_json::json!({ "role": "user", "content": t })).unwrap()
    }

    pub(crate) fn turn(ids: &[&str]) -> Arc<TurnState> {
        let t = Arc::new(TurnState::new());
        for id in ids {
            crate::work_agent::agent_queue_msg(&t, id.to_string(), msg(id)).unwrap();
        }
        t
    }

    pub(crate) fn queued(t: &TurnState) -> Vec<String> {
        t.queue.lock().unwrap().iter().map(|(i, _)| i.clone()).collect()
    }

    /// A channel that records every event sent on it.
    pub(crate) fn recording() -> (Channel<WorkAgentEvent>, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = events.clone();
        let ch = Channel::new(move |b| {
            if let crate::ipc::InvokeResponseBody::Json(s) = b {
                sink.lock().unwrap().push(serde_json::from_str::<serde_json::Value>(&s).unwrap());
            }
            Ok(())
        });
        (ch, events)
    }

    pub(crate) fn drained(ev: &std::sync::Mutex<Vec<serde_json::Value>>) -> Vec<String> {
        ev.lock().unwrap().iter().filter(|e| e["type"] == "queuedrained").flat_map(|e| e["ids"].as_array().unwrap().clone()).map(|v| v.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_request_keeps_the_message_queued_until_delivered() {
        let t = turn(&["a", "b"]);
        assert!(request(&t, "b"));
        assert!(request(&t, "b"), "asking twice is harmless");
        assert!(!request(&t, "gone"));
        let r = take_requests(&t);
        assert_eq!(r.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["b"]);
        assert!(take_requests(&t).is_empty(), "handed to the engine once");
        // the turn could still end here: nothing left the queue yet
        assert_eq!(queued(&t), ["a", "b"]);
        assert!(!t.interrupt.load(Ordering::Relaxed), "never interrupts the round");
        let (ch, events) = recording();
        deliver(&t, &ch, &t.stop, r, &mut RoundClock::new());
        assert_eq!(queued(&t), ["a"], "only the delivered one left");
        let kinds: Vec<String> = events.lock().unwrap().iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(kinds, ["roundend", "queuedrained", "roundstart"]);
        assert_eq!(events.lock().unwrap()[1]["ids"], serde_json::json!(["b"]));
    }

    #[test]
    fn stopped_finished_or_removed_messages_are_refused() {
        let t = turn(&["a"]);
        assert!(request(&t, "a"));
        crate::work_agent::agent_remove_msg(&t, "a").unwrap();
        assert!(take_requests(&t).is_empty(), "removed before the engine got it");
        let t = turn(&["a"]);
        crate::work_agent::agent_stop(&t);
        assert!(!request(&t, "a"));
        let t = turn(&["a"]);
        t.done.store(true, Ordering::Relaxed);
        assert!(!request(&t, "a"));
        assert_eq!(queued(&t), ["a"], "left for the next turn");
    }

    #[test]
    fn a_message_the_engine_holds_cannot_be_removed() {
        let t = turn(&["a"]);
        set_handed_over(&t, "a", true);
        assert!(crate::work_agent::agent_remove_msg(&t, "a").is_err());
        assert_eq!(queued(&t), ["a"]);
        set_handed_over(&t, "a", false);
        crate::work_agent::agent_remove_msg(&t, "a").unwrap();
        assert!(queued(&t).is_empty());
    }

    #[test]
    fn take_only_leaves_plain_queued_messages() {
        let t = turn(&["a", "b", "c"]);
        let got = take_only(&t, &["b".into()]);
        assert_eq!(got.len(), 1);
        assert_eq!(queued(&t), ["a", "c"]);
    }

    #[test]
    fn the_gate_opens_when_the_last_parallel_tool_ends() {
        let mut g = ToolGate::default();
        assert!(!g.all_ended(0), "only writing: no boundary");
        assert!(!g.all_ended(1));
        assert!(!g.all_ended(2));
        assert!(!g.all_ended(1), "one of two parallel calls is still running");
        assert!(g.all_ended(0));
        assert!(!g.all_ended(0), "once per boundary");
    }

    /// A question or approval card: no command could finish, so the message
    /// interrupts. Engine-internal waits (`send-*`) don't count.
    #[test]
    fn a_message_while_the_agent_asks_interrupts() {
        let t = turn(&["q"]);
        t.soft_interrupt.store(true, Ordering::Relaxed);
        let (tx, _rx) = tokio::sync::oneshot::channel();
        t.ask_pending.lock().unwrap().insert("send-1".into(), tx);
        assert!(request(&t, "q"));
        assert!(!t.interrupt.load(Ordering::Relaxed));
        let (tx, _rx) = tokio::sync::oneshot::channel();
        t.ask_pending.lock().unwrap().insert("ask-1".into(), tx);
        assert!(request(&t, "q"));
        assert!(t.interrupt.load(Ordering::Relaxed));
        assert_eq!(queued(&t), ["q"], "it leaves the queue as the next prompt");
    }
}
