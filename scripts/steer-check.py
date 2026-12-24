"""`work-acceptance.sh steer`: messages sent mid-turn, against a real engine.

usage: steer-check.py BASE_URL ENGINE MODEL WORKSPACE [case ...]

mid   sent while a command runs: the command ends normally with its output,
      the message is delivered between that and the next step, same turn
long  the same with 20 s (agy moves it to the background after 10 s)
par   the same with two parallel commands: both finish first
late  sent while the final text streams: delivered once, answered, same turn
sendnow  ↑ (Send now) on a plainly queued message: interrupts the command,
      and the same turn answers the message
now   ↑ on a message waiting for the command: interrupts, delivered once
stop  Stop right after it: the turn ends, the message is not delivered twice
"""
import json, sys, time, urllib.request, uuid

base, engine, model, ws = sys.argv[1:5]
cases = sys.argv[5:] or ["mid", "late", "stop"]
LIMIT = 110


def post(cmd, args):
    r = urllib.request.Request(base + "/invoke", json.dumps({"cmd": cmd, "args": args}).encode(), {"content-type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=30))


def ok(cmd, args):
    r = post(cmd, args)
    assert r["ok"], (cmd, r)
    return r["data"]


def turn(name, prompt, when, extra=None):
    """Run one turn; `when(ev, evs)` true = send WORD after the step."""
    ch, sid, mid = str(uuid.uuid4()), f"steer-{name}-{uuid.uuid4()}", str(uuid.uuid4())
    tid = ok("work_agent_start", {"engine": engine, "model": model, "workspace": ws, "sessionId": sid, "freshSession": True,
                                  "messages": [{"role": "user", "content": prompt}], "onEvent": {"__bridge_channel": ch}})
    evs, sent, t0 = [], None, time.time()
    while time.time() - t0 < LIMIT:
        got = json.load(urllib.request.urlopen(f"{base}/poll/{ch}", timeout=30)).get("events", [])
        for ev in got:
            ev["t"] = round(time.time() - t0, 1)
            evs.append(ev)
        if sent is None and any(when(e, evs) for e in got):
            if name != "late":
                time.sleep(1.5)
            ok("work_agent_queue", {"turnId": tid, "id": mid, "message": {"role": "user", "content": "One more thing: your final reply must contain the word PAPAYA."}})
            r = "plain" if name == "sendnow" else ok("work_agent_send_after_step", {"turnId": tid, "msgId": mid})
            sent = round(time.time() - t0, 1)
            print(f"  [{name}] sent at {sent}s: {r}")
            if extra:
                time.sleep(1)
                extra(tid, mid)
        if got and any(e["type"] in ("done", "error") for e in got):
            break
        time.sleep(0.15)
    for e in evs:
        if e["type"] in ("toolstart", "toolend", "queuedrained", "roundstart", "done", "error", "displaynote"):
            print(f"  [{name}] {e['t']:6} {e['type']:12} {json.dumps({k: v for k, v in e.items() if k not in ('type', 't')})[:150]}")
    text = "".join(e["text"] for e in evs if e["type"] == "token")
    print(f"  [{name}] text: {text[-220:]!r}")
    assert sent is not None, "the message was never sent"
    assert evs[-1]["type"] == "done", evs[-1]
    drains = [i for i, e in enumerate(evs) if e["type"] == "queuedrained"]
    assert sum(e["ids"].count(mid) for e in evs if e["type"] == "queuedrained") <= 1, "delivered twice"
    after = "".join(e["text"] for e in evs[drains[0]:] if e["type"] == "token") if drains else ""
    return evs, drains, after


def cmd(word, secs):
    return f"python3 -c \"import time; time.sleep({secs}); print('{word[:2]}'+'{word[2:]}')\""


tool = lambda e, evs: e["type"] == "toolstart"  # some agents name the card before its command is known
for c in cases:
    print(f"== {c} ({engine})")
    if c in ("mid", "long"):
        evs, dr, after = turn(c, f"Run exactly this shell command in the foreground and wait for it: {cmd('ALPHADONE', 7 if c == 'mid' else 20)}\nWhen it is finished, as a separate step run: {cmd('BETADONE', 1)}\nThen reply with the outputs in one short sentence.", tool)
        ends = [i for i, e in enumerate(evs) if e["type"] == "toolend"]
        if c == "mid":
            assert "ALPHADONE" in evs[ends[0]]["output"], "the running command was cut off"
        else:
            assert evs[dr[0]]["t"] - next(e["t"] for e in evs if e["type"] == "toolstart") > 18, "the running command was not waited for"
        assert dr and ends[0] < dr[0], "delivered before the command ended"
        later = [i for i in ends if i > dr[0]]
        print("  steps after delivery:", len(later), "| before the second command:", bool(later))
        assert "PAPAYA" in after.upper() and evs[-1].get("stopped") is False
    elif c == "par":
        evs, dr, after = turn(c, f"In ONE step, make two parallel shell tool calls: (1) {cmd('ALPHADONE', 3)} (2) {cmd('BETADONE', 9)} . Wait for both, then reply with their outputs in one short sentence.", tool)
        out = [(i, e["output"]) for i, e in enumerate(evs) if e["type"] == "toolend"]
        starts = [i for i, e in enumerate(evs) if e["type"] == "toolstart"]
        print("  really parallel:", len(starts) > 1 and starts[1] < out[0][0])
        assert any("BETADONE" in o for _, o in out) and any("ALPHADONE" in o for _, o in out), out
        assert dr and "PAPAYA" in after.upper() and evs[-1].get("stopped") is False
    elif c == "late":
        evs, dr, after = turn(c, "Without using any tools, write 150 words about rivers.", lambda e, evs: e["type"] == "token")
        assert dr and "PAPAYA" in after.upper() and evs[-1].get("stopped") is False
    elif c in ("now", "sendnow") and engine == "pi":
        print("SKIP: pi can't end just a round; the window stops the turn and starts a new one"); continue
    elif c in ("now", "sendnow"):
        evs, dr, after = turn(c, f"Run exactly this shell command in the foreground: {cmd('ALPHADONE', 30)}\nThen reply DONE.", tool,
                              lambda t, m: print("  send now:", ok("work_agent_send_now", {"turnId": t, "msgId": m})))
        assert dr and "PAPAYA" in after.upper() and evs[-1].get("stopped") is False
        # (afterwards the model may choose to run the command again)
        assert evs[dr[0]]["t"] - next(e["t"] for e in evs if e["type"] == "toolstart") < 25, "not interrupted"
        assert not any("ALPHADONE" in e.get("output", "") for e in evs[:dr[0]]), "not interrupted"
    elif c == "stop":
        evs, dr, after = turn(c, f"Run exactly this shell command in the foreground: {cmd('ALPHADONE', 30)}\nThen reply DONE.", tool,
                              lambda t, m: ok("work_agent_stop", {"turnId": t}))
        assert evs[-1].get("stopped") is True, evs[-1]
        print("  after Stop the message is", "in the thread (the engine already held it)" if dr else "back with the user")
        assert not after.strip(), after
    print(f"PASS {c} {engine}")
