import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { handlePanelRequest, panelUrl, parsePanelRequest, type PanelHost } from "../src/lib/pluginBridge.ts";

test("only well-formed requests for known methods are accepted", () => {
  assert.deepEqual(parsePanelRequest({ vicuna: 1, id: 1, method: "getTheme" }), { id: 1, method: "getTheme", params: {} });
  assert.equal(parsePanelRequest({ vicuna: 1, id: "a", method: "storage.get", params: { key: "k" } })?.method, "storage.get");
  for (const bad of [
    null, "x", 3, {}, { id: 1, method: "getTheme" },
    { vicuna: 2, id: 1, method: "getTheme" },
    { vicuna: 1, id: {}, method: "getTheme" },
    { vicuna: 1, id: 1, method: "exec" },
    { vicuna: 1, id: 1, method: "storage.get", params: [] },
    { vicuna: 1, id: 1, method: "__proto__" },
    { vicuna: 1, id: "x".repeat(65), method: "getTheme" }
  ]) assert.equal(parsePanelRequest(bad), null, JSON.stringify(bad));
});

function fakeHost() {
  const store = new Map<string, unknown>();
  const calls: string[] = [];
  const titles: (string | null)[] = [];
  const host: PanelHost = {
    theme: () => ({ base: "dark", vars: { "--bg": "#000" } }),
    context: () => ({ sessionId: "s1", title: "T", workspace: "/ws", mode: "work" }),
    setTitle: (t) => { titles.push(t); },
    async storage(cmd, key, value) {
      calls.push(cmd);
      if (cmd === "plugin_storage_get") return store.get(key!) ?? null;
      if (cmd === "plugin_storage_set") return void store.set(key!, value), true;
      if (cmd === "plugin_storage_remove") return void store.delete(key!), true;
      return [...store.keys()];
    }
  };
  return { host, store, calls, titles };
}

test("requests are answered with the same id, errors as messages", async () => {
  const { host, store, titles } = fakeHost();
  const ask = (method: string, params?: object) => handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 7, method, params })!, host);
  assert.deepEqual(await ask("getTheme"), { vicuna: 1, id: 7, result: { base: "dark", vars: { "--bg": "#000" } } });
  assert.equal(((await ask("getContext")).result as any).workspace, "/ws");
  assert.deepEqual(await ask("setTitle", { title: "25:00 - Time to focus!" }), { vicuna: 1, id: 7, result: true });
  assert.deepEqual(await ask("setTitle", { title: "  04:56\n-\tBreak  " }), { vicuna: 1, id: 7, result: true });
  assert.deepEqual(await ask("setTitle", { title: "x".repeat(80) }), { vicuna: 1, id: 7, result: true });
  assert.deepEqual(await ask("setTitle", { title: "   " }), { vicuna: 1, id: 7, result: true });
  assert.deepEqual(await ask("setTitle", { title: null }), { vicuna: 1, id: 7, result: true });
  assert.deepEqual(titles, ["25:00 - Time to focus!", "04:56 - Break", "x".repeat(64), null, null]);
  assert.match((await ask("setTitle", { title: 42 })).error!, /title must be/);
  assert.deepEqual(await ask("storage.set", { key: "note", value: { text: "hi" } }), { vicuna: 1, id: 7, result: true });
  assert.deepEqual(store.get("note"), { text: "hi" });
  assert.deepEqual((await ask("storage.get", { key: "note" })).result, { text: "hi" });
  assert.deepEqual((await ask("storage.keys")).result, ["note"]);
  await ask("storage.remove", { key: "note" });
  assert.equal((await ask("storage.get", { key: "note" })).result, null);
  assert.match((await ask("storage.get", {})).error!, /key must be/);
  assert.match((await ask("storage.get", { key: "a\nb" })).error!, /key must be/);
  assert.match((await ask("storage.set", { key: "big", value: "x".repeat(70_000) })).error!, /at most 64 KB/);
});

test("open and copy take only safe values and never fall through", async () => {
  const { host } = fakeHost();
  const opened: string[] = [];
  const copied: string[] = [];
  const withExtras: PanelHost = {
    ...host,
    open: (u) => (opened.push(u), true),
    copy: (t) => (copied.push(t), true)
  };
  const ask = (method: string, params?: object) =>
    handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 3, method, params })!, withExtras);
  assert.deepEqual(await ask("open", { url: "https://deck.ts.net:6080/vnc.html?autoconnect=1" }), {
    vicuna: 1,
    id: 3,
    result: true
  });
  assert.deepEqual(opened, ["https://deck.ts.net:6080/vnc.html?autoconnect=1"]);
  for (const bad of [
    "javascript:alert(1)",
    "file:///etc/passwd",
    "data:text/html,<b>hi",
    "/relative",
    "https://user:pw@host/",
    "",
    "x".repeat(2100)
  ]) {
    assert.match((await ask("open", { url: bad })).error!, /url/, JSON.stringify(bad));
  }
  assert.deepEqual(await ask("copy", { text: "s3cret" }), { vicuna: 1, id: 3, result: true });
  assert.deepEqual(copied, ["s3cret"]);
  assert.match((await ask("copy", { text: "" })).error!, /text must/);
  assert.match((await ask("copy", { text: "y".repeat(9000) })).error!, /at most/);
  // an app that predates these methods answers false instead of opening
  const plain = await handlePanelRequest(
    parsePanelRequest({ vicuna: 1, id: 4, method: "open", params: { url: "https://h/" } })!,
    host
  );
  assert.deepEqual(plain, { vicuna: 1, id: 4, result: false });
});

test("browse only sends the built-in browser to this host", async () => {
  const { host } = fakeHost();
  const browsed: string[] = [];
  const withBrowser: PanelHost = { ...host, browse: (u) => (browsed.push(u), true) };
  const ask = (params?: object) =>
    handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 9, method: "browse", params })!, withBrowser);
  assert.deepEqual(await ask({ url: "http://127.0.0.1:6080/vnc.html?autoconnect=1&resize=scale" }), {
    vicuna: 1,
    id: 9,
    result: true
  });
  assert.equal(browsed.length, 1);
  for (const bad of [
    "https://evil.example/x",
    "http://192.168.1.4:6080/",
    "http://user:pw@localhost:1/",
    "javascript:alert(1)"
  ]) {
    assert.match((await ask({ url: bad })).error!, /url/, bad);
  }
  assert.equal(browsed.length, 1, "a rejected URL never reaches the host");
  // an app that predates the method answers false instead of opening anything
  const plain = await handlePanelRequest(
    parsePanelRequest({ vicuna: 1, id: 10, method: "browse", params: { url: "http://localhost:9/" } })!,
    host
  );
  assert.deepEqual(plain, { vicuna: 1, id: 10, result: false });
});

test("action only names ids and goes through the host", async () => {
  const { host } = fakeHost();
  const calls: string[] = [];
  const withAction: PanelHost = { ...host, action: async (s, a) => (calls.push(`${s}/${a}`), { content: "ok", isError: false, openUrl: null }) };
  const ok = await handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 11, method: "action", params: { server: "studio", action: "stop" } })!, withAction);
  assert.deepEqual(ok, { vicuna: 1, id: 11, result: { content: "ok", isError: false, openUrl: null } });
  for (const params of [{ server: "../x", action: "stop" }, { server: "studio" }, { server: "studio", action: "Stop" }, { server: 1, action: "stop" }]) {
    const r = await handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 12, method: "action", params })!, withAction);
    assert.ok(r.error, JSON.stringify(params));
  }
  assert.deepEqual(calls, ["studio/stop"]);
  const old = await handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 13, method: "action", params: { server: "studio", action: "stop" } })!, host);
  assert.ok(old.error);
});

test("settings.* only pass a server id, a setting name and a short string", async () => {
  const { host } = fakeHost();
  const sets: string[] = [];
  const h: PanelHost = { ...host, settingsGet: async (s) => [{ key: "THEME", value: s }], settingsSet: async (s, k, v) => (sets.push(`${s}:${k}=${v}`), []) };
  const ask = (id: number, method: string, params: unknown) => handlePanelRequest(parsePanelRequest({ vicuna: 1, id, method, params })!, h);
  assert.deepEqual(await ask(1, "settings.get", { server: "studio" }), { vicuna: 1, id: 1, result: [{ key: "THEME", value: "studio" }] });
  assert.deepEqual((await ask(2, "settings.set", { server: "studio", key: "REMOTION_STUDIO_ACCENT", value: "#d1242f" })).result, []);
  for (const params of [{ server: "studio", key: "a b", value: "x" }, { server: "studio", key: "K", value: 1 }, { server: "studio", key: "K", value: "x".repeat(300) }, { server: "../s", key: "K", value: "x" }]) {
    assert.ok((await ask(3, "settings.set", params)).error, JSON.stringify(params));
  }
  assert.deepEqual(sets, ["studio:REMOTION_STUDIO_ACCENT=#d1242f"]);
  assert.ok((await handlePanelRequest(parsePanelRequest({ vicuna: 1, id: 4, method: "settings.get", params: { server: "studio" } })!, host)).error);
});

test("panel URLs only come from a well-formed server path", () => {  const pb = "/plugin-panel/scratchpad/0123abcd/";
  assert.equal(panelUrl("http://127.0.0.1:7421/", pb, "panel.html"), "http://127.0.0.1:7421/plugin-panel/scratchpad/0123abcd/panel.html");
  assert.equal(panelUrl(null, pb, "panel.html"), null);
  assert.equal(panelUrl("http://h", "/plugin-panel/x/../../", "panel.html"), null);
  assert.equal(panelUrl("http://h", pb, "../install.json"), null);
  assert.equal(panelUrl("http://h", pb, ".env"), null);
});

test("SidePanel renders plugin tabs using t.title rather than explorerRootBase", () => {
  const src = readFileSync(new URL("../src/lib/SidePanel.svelte", import.meta.url), "utf8");
  assert.match(src, /const tabTitle = t\.kind === "files" \|\| t\.kind === "git" \? explorerRootBase \|\| t\.title : t\.title/);
});
