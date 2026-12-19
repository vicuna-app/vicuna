<script lang="ts">
  // Per-session cross-session permissions (read / message / remote servers).
  import type { Chat } from "$lib/store";
  import { MAX_REPORT_HOPS, clampReportHops, sessionPermissions } from "$lib/leadSessions";
  import { hasWorkspace, workspaceDefaultTitle } from "$lib/workspaceDefaults";
  import { listBackendSavedServers, listServers, shareSavedServer } from "$lib/bridge";
  import { NO_SAVED_SERVERS, addableServers, remotePermissionText, serverHost, type SavedServerRow } from "$lib/savedServers";

  let {
    chat,
    busy,
    onSet,
    onSetDefault,
    onSetWorkspaceDefault,
    onClose,
    serverName = "this computer",
    remoteServerId = null
  }: {
    chat: Chat;
    busy: boolean;
    onSet: (key: "read" | "message" | "remote" | "reportHops" | "servers", value: boolean | number | Record<string, boolean>) => Promise<void>;
    onSetDefault?: () => Promise<void>;
    onSetWorkspaceDefault?: () => Promise<void>;
    onClose: () => void;
    /** Display name of the server this session runs on. */
    serverName?: string;
    /** Saved-server id when the window views a remote server, else null. */
    remoteServerId?: string | null;
  } = $props();

  // Servers saved on the session's server (token-free) + this app's extras.
  let onServerList = $state<SavedServerRow[] | null>(null);
  let clientList = $state<SavedServerRow[]>([]);
  let listErr = $state<string | null>(null);
  let adding = $state<string | null>(null);
  const addable = $derived(remoteServerId ? addableServers(clientList, onServerList ?? [], remoteServerId) : []);
  async function loadSaved() {
    try {
      onServerList = await listBackendSavedServers();
      listErr = null;
    } catch (e) {
      listErr = e instanceof Error ? e.message : String(e);
    }
    if (remoteServerId) clientList = await listServers().catch(() => []);
  }
  $effect(() => { void loadSaved(); });
  async function addToServer(sourceId: string) {
    if (!remoteServerId || adding) return;
    adding = sourceId;
    listErr = null;
    try {
      onServerList = await shareSavedServer(remoteServerId, sourceId);
    } catch (e) {
      listErr = e instanceof Error ? e.message : String(e);
    } finally {
      adding = null;
    }
  }

  const perms = $derived(sessionPermissions(chat));
  const workspace = $derived(chat.workspace ?? null);
  const hasWs = $derived(hasWorkspace(workspace));

  let saving = $state(false);
  let feedback = $state("");
  let saveErr = $state<string | null>(null);
  let timer: ReturnType<typeof setTimeout>;
  $effect(() => () => clearTimeout(timer));
  async function setDefault(scope: "global" | "workspace") {
    saving = true;
    feedback = "";
    saveErr = null;
    clearTimeout(timer);
    try {
      if (scope === "workspace") await onSetWorkspaceDefault?.();
      else await onSetDefault?.();
      feedback = scope === "workspace" ? "Saved for this workspace" : "Saved as default";
      timer = setTimeout(() => { feedback = ""; }, 2500);
    } catch (e) {
      saveErr = e instanceof Error ? e.message : String(e);
    } finally {
      saving = false;
    }
  }

  function commitReportHops(raw: string) {
    const parsed = clampReportHops(Number(raw));
    if (parsed === undefined || parsed === perms.reportHops) return;
    void onSet("reportHops", parsed);
  }
</script>

<button class="confirm-backdrop" data-testid="permissions-backdrop" aria-label="Close permissions" onclick={onClose} tabindex="-1"></button>
<div class="confirm-card permissions-modal" role="dialog" aria-modal="true" aria-labelledby="permissions-title" data-testid="permissions-modal">
  <button class="modal-x" aria-label="Close permissions" onclick={onClose}>×</button>
  <h2 id="permissions-title">Permissions · {chat.title}</h2>
  <label class="permission-row"><input type="checkbox" data-testid="permission-read" checked={perms.read} disabled={busy} onchange={(e) => void onSet("read", e.currentTarget.checked)} /><span><b>Read other sessions</b><small>Read another session’s history or state.</small></span></label>
  <div class="permission-group">
    <label class="permission-row"><input type="checkbox" data-testid="permission-message" checked={perms.message} disabled={busy} onchange={(e) => void onSet("message", e.currentTarget.checked)} /><span><b>Message other sessions</b><small>Send messages to other sessions, create new ones, and start turns.</small></span></label>
    <label class="permission-subrow" class:disabled={!perms.message || chat.role === "lead"}>
      <span>
        <b>Max auto-report hops</b>
        <small>{chat.role === "lead" ? "Lead sessions have no hop limit." : "Chained report callbacks allowed before requiring a manual follow-up (default 5)."}</small>
      </span>
      <input
        type="number"
        min="0"
        max={MAX_REPORT_HOPS}
        step="1"
        data-testid="permission-report-hops"
        value={perms.reportHops}
        disabled={busy || !perms.message || chat.role === "lead"}
        onchange={(e) => commitReportHops(e.currentTarget.value)}
      />
    </label>
  </div>
  <label class="permission-row"><input type="checkbox" data-testid="permission-remote" checked={perms.remote} disabled={busy} onchange={(e) => void onSet("remote", e.currentTarget.checked)} /><span><b>Use sessions on other servers</b><small>List, read, search, and (with Message other sessions) create and message sessions on other servers. As the lead, also stop and archive sessions there{chat.role === "lead" ? "" : " (stopping/archiving needs the lead)"}.</small></span></label>
  <div class="saved-servers" data-testid="saved-servers">
    <b class="saved-title" data-testid="saved-servers-title">{remotePermissionText(serverName, !!remoteServerId)}</b>
    {#if onServerList === null && !listErr}
      <small class="muted">Loading…</small>
    {:else if onServerList && onServerList.length === 0}
      <small class="muted" data-testid="saved-servers-empty">{NO_SAVED_SERVERS}</small>
    {:else if onServerList}
      <ul data-testid="saved-servers-list">
        {#each onServerList as sv (sv.id)}
          <li class:off={!perms.remote || chat.permissions?.servers?.[sv.id] === false}><span>{sv.name}</span><small>{serverHost(sv.url)}</small>
            <label class="switch" title={perms.remote ? "Let this session use this server" : "Turn on “Use sessions on other servers” first"}>
              <input type="checkbox" role="switch" data-testid="saved-server-toggle" aria-label={`Use ${sv.name} in this session`} checked={chat.permissions?.servers?.[sv.id] !== false} disabled={busy || !perms.remote} onchange={(e) => void onSet("servers", { [sv.id]: e.currentTarget.checked })} />
              <span class="slider"></span>
            </label></li>
        {/each}
      </ul>
    {/if}
    {#if listErr}<small class="saved-err" role="alert">{listErr}</small>{/if}
    {#if remoteServerId && addable.length > 0}
      <div class="saved-add" data-testid="saved-servers-add">
        <small class="muted">Add from this app (copies its address and token to {serverName}):</small>
        <ul>
          {#each addable as sv (sv.id)}
            <li><span>{sv.name}</span><small>{serverHost(sv.url)}</small>
              <button type="button" class="perm-btn" data-testid="saved-server-add-btn" disabled={adding !== null} onclick={() => addToServer(sv.id)}>{adding === sv.id ? "Adding…" : "Add"}</button></li>
          {/each}
        </ul>
      </div>
    {/if}
  </div>
  {#if onSetDefault || onSetWorkspaceDefault}
    <div class="perm-defaults">
      <span class="perm-feedback" role="status">{saveErr ?? feedback}</span>
      {#if onSetDefault}
        <button type="button" class="perm-btn" data-testid="set-default-permissions-btn" disabled={busy || saving} onclick={() => setDefault("global")} title="Save these permissions as the default for new Work sessions in every folder.">{saving ? "Saving…" : "Set default"}</button>
      {/if}
      {#if onSetWorkspaceDefault}
        <button type="button" class="perm-btn" data-testid="set-workspace-default-permissions-btn" disabled={busy || saving || !hasWs} onclick={() => setDefault("workspace")} title={workspaceDefaultTitle("permission", workspace)}>Set workspace default</button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .confirm-card.permissions-modal { top: 50%; width: min(520px, calc(100vw - 48px)); padding: 24px; border: 1px solid var(--border); border-radius: 18px; background: var(--card); }
  .confirm-card.permissions-modal h2 { margin: 0 36px 22px 0; font-size: 18px; }
  .permission-row { display: flex; align-items: flex-start; gap: 12px; padding: 14px 0; border-top: 1px solid var(--border); cursor: pointer; }
  .permission-row input { margin-top: 3px; accent-color: var(--accent); }
  .permission-row span, .permission-subrow span { display: grid; gap: 4px; }
  .permission-row small, .permission-subrow small { color: var(--muted); }
  .permission-subrow { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 0 0 14px 28px; cursor: pointer; }
  .permission-subrow.disabled { opacity: 0.55; cursor: default; }
  .permission-subrow input[type="number"] { width: 64px; padding: 5px 8px; border: 1px solid var(--border); border-radius: 8px; background: var(--bg); color: var(--text); font: inherit; text-align: center; flex-shrink: 0; }
  .saved-servers { display: grid; gap: 6px; padding: 0 0 14px 28px; font-size: 13px; }
  .saved-servers ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 4px; }
  .saved-servers li { display: flex; align-items: center; gap: 8px; }
  .saved-servers li small { color: var(--muted); flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .saved-servers .muted { color: var(--muted); }
  .saved-servers li.off > span, .saved-servers li.off > small { opacity: 0.5; }
  .switch { position: relative; display: inline-block; width: 30px; height: 18px; flex: none; }
  .switch input { position: absolute; opacity: 0; inset: 0; margin: 0; cursor: pointer; }
  .switch input:disabled { cursor: default; }
  .switch .slider { position: absolute; inset: 0; border-radius: 999px; background: var(--hover-3, #8884); transition: background 0.15s; pointer-events: none; }
  .switch .slider::before { content: ""; position: absolute; width: 14px; height: 14px; left: 2px; top: 2px; border-radius: 50%; background: #fff; transition: transform 0.15s; }
  .switch input:checked + .slider { background: var(--accent); }
  .switch input:checked + .slider::before { transform: translateX(12px); }
  .switch input:disabled + .slider { opacity: 0.5; }
  .switch input:focus-visible + .slider { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (prefers-reduced-motion: reduce) { .switch .slider, .switch .slider::before { transition: none; } }
  .saved-err { color: var(--danger, #c33); }
  .saved-add { display: grid; gap: 4px; margin-top: 4px; }
  .perm-defaults { display: flex; align-items: center; justify-content: flex-end; gap: 8px; padding-top: 14px; border-top: 1px solid var(--border); }
  .perm-feedback { flex: 1; color: var(--muted); font-size: 12px; }
  .perm-btn { padding: 6px 12px; border: 1px solid var(--border); border-radius: 999px; background: transparent; color: var(--text); font: inherit; font-size: 13px; cursor: pointer; }
  .perm-btn:hover:not(:disabled) { background: var(--hover); }
  .perm-btn:disabled { opacity: 0.55; cursor: default; }
  input { -webkit-user-select: text; user-select: text; }
  .confirm-backdrop { position: fixed; inset: 0; background: transparent; border: none; cursor: default; z-index: 50; }
  .confirm-card { position: fixed; left: 50%; top: 38%; transform: translate(-50%, -50%); z-index: 51; background: var(--card); border-radius: 24px; box-shadow: 0 24px 80px rgba(0,0,0,.18); padding: 26px 26px 22px 26px; width: 340px; max-width: calc(100vw - 48px); box-sizing: border-box; }
  .modal-x { position: absolute; top: 10px; right: 10px; width: 32px; height: 32px; border: none; background: transparent; border-radius: 50%; cursor: pointer; color: var(--icon-dim); font-size: 20px; line-height: 1; display: flex; align-items: center; justify-content: center; }
  .modal-x:hover { background: var(--hover); color: var(--text); }
  @media (max-width: 700px) {
    .confirm-card { width: calc(100vw - 32px); }
  }
</style>
