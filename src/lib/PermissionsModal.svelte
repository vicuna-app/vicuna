<script lang="ts">
  // Per-session cross-session permissions (read / message / remote servers).
  import type { Chat } from "$lib/store";
  import { MAX_REPORT_HOPS, clampReportHops, sessionPermissions } from "$lib/leadSessions";
  import { hasWorkspace, workspaceDefaultTitle } from "$lib/workspaceDefaults";

  let {
    chat,
    busy,
    onSet,
    onSetDefault,
    onSetWorkspaceDefault,
    onClose
  }: {
    chat: Chat;
    busy: boolean;
    onSet: (key: "read" | "message" | "remote" | "reportHops", value: boolean | number) => Promise<void>;
    onSetDefault?: () => Promise<void>;
    onSetWorkspaceDefault?: () => Promise<void>;
    onClose: () => void;
  } = $props();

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
  <label class="permission-row"><input type="checkbox" data-testid="permission-remote" checked={perms.remote} disabled={busy} onchange={(e) => void onSet("remote", e.currentTarget.checked)} /><span><b>Use sessions on other servers</b><small>List, read, search, and (with Message other sessions) create and message sessions on servers saved on this machine. As the lead, also stop and archive sessions there{chat.role === "lead" ? "" : " (stopping/archiving needs the lead)"}.</small></span></label>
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
