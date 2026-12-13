<script lang="ts">
  // Telegram-style "search in this session": a bar over the thread with a
  // result list (newest first). Picking a hit asks the parent to scroll to
  // that message and flash it; ↑/↓ in the bar step older/newer hits.
  import { tick } from "svelte";
  import { searchThread, hitTime, markParts, type SearchableMsg } from "$lib/threadSearch";

  let {
    messages,
    onJump,
    onClose
  }: {
    messages: readonly SearchableMsg[];
    onJump: (index: number) => void;
    onClose: () => void;
  } = $props();

  let query = $state("");
  let debounced = $state("");
  let sel = $state(0);
  let listOpen = $state(true);
  let inputEl = $state<HTMLInputElement | null>(null);
  let listEl = $state<HTMLDivElement | null>(null);

  $effect(() => {
    const q = query;
    const t = setTimeout(() => { debounced = q; sel = 0; listOpen = true; }, 120);
    return () => clearTimeout(t);
  });
  const hits = $derived(searchThread(messages, debounced));

  export function focus() {
    inputEl?.focus();
    inputEl?.select();
    listOpen = true;
  }
  $effect(() => { inputEl?.focus(); });

  function pick(i: number) {
    if (!hits.length) return;
    sel = Math.max(0, Math.min(hits.length - 1, i));
    listOpen = false;
    onJump(hits[sel].index);
  }
  async function moveSel(d: number) {
    if (!hits.length) return;
    sel = Math.max(0, Math.min(hits.length - 1, sel + d));
    await tick();
    listEl?.querySelector(`[data-hit="${sel}"]`)?.scrollIntoView({ block: "nearest" });
  }

  function onKey(e: KeyboardEvent) {
    e.stopPropagation();
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f") { e.preventDefault(); focus(); return; }
    if (e.key === "Escape") { e.preventDefault(); if (listOpen && hits.length && debounced) listOpen = false; else onClose(); return; }
    if (e.key === "Enter") {
      e.preventDefault();
      // first Enter opens the selected hit; later ones walk to older hits
      if (listOpen) pick(sel);
      else pick(sel + (e.shiftKey ? -1 : 1));
      return;
    }
    if (e.key === "ArrowDown") { e.preventDefault(); if (listOpen) void moveSel(1); else pick(sel - 1); return; }
    if (e.key === "ArrowUp") { e.preventDefault(); if (listOpen) void moveSel(-1); else pick(sel + 1); }
  }
</script>

<div class="tsearch" data-testid="thread-search">
  <div class="tsearch-bar">
    <svg class="tsearch-glass" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>
    <input
      bind:this={inputEl}
      bind:value={query}
      class="tsearch-input"
      data-testid="thread-search-input"
      placeholder="Search this session"
      aria-label="Search this session"
      spellcheck="false"
      onkeydown={onKey}
      onfocus={() => { if (debounced) listOpen = true; }}
    />
    {#if query}
      <button class="tsearch-clear" aria-label="Clear search" onclick={() => { query = ""; inputEl?.focus(); }}>×</button>
    {/if}
    <!-- ↑ = older (up the thread), ↓ = newer, like Telegram -->
    <button class="tsearch-nav" data-testid="thread-search-older" aria-label="Older match" disabled={!hits.length || (!listOpen && sel >= hits.length - 1)} onclick={() => pick(listOpen ? sel : sel + 1)}>
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 15 6-6 6 6"/></svg>
    </button>
    <span class="tsearch-count" data-testid="thread-search-count">{debounced.trim() ? (hits.length ? `${sel + 1} of ${hits.length}` : "No results") : ""}</span>
    <button class="tsearch-nav" data-testid="thread-search-newer" aria-label="Newer match" disabled={!hits.length || listOpen || sel <= 0} onclick={() => pick(sel - 1)}>
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>
    </button>
    <button class="tsearch-close" data-testid="thread-search-close" aria-label="Close search" onclick={onClose}>
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M6 6l12 12M18 6 6 18"/></svg>
    </button>
  </div>
  {#if listOpen && hits.length}
    <div class="tsearch-list" role="listbox" bind:this={listEl} data-testid="thread-search-results">
      {#each hits as h, k (h.index)}
        <button class="tsearch-hit" class:sel={k === sel} data-hit={k} role="option" aria-selected={k === sel} onmousemove={() => (sel = k)} onclick={() => pick(k)}>
          <span class="tsearch-hit-top">
            <span class="tsearch-role">{h.role === "user" ? "You" : "Assistant"}</span>
            <span class="tsearch-time">{hitTime(h.createdAt)}</span>
          </span>
          <span class="tsearch-snip">{#each markParts(h.snippet, debounced) as p, j (j)}{#if p.hit}<mark>{p.t}</mark>{:else}{p.t}{/if}{/each}</span>
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .tsearch { position: absolute; top: 8px; left: 50%; transform: translateX(-50%); width: min(720px, calc(100% - 24px)); z-index: 30; display: flex; flex-direction: column; gap: 6px; }
  .tsearch-bar { display: flex; align-items: center; gap: 4px; padding: 4px 6px 4px 10px; border-radius: 999px; background: var(--bg-2, var(--bg)); border: 1px solid var(--border-2, var(--border)); box-shadow: 0 6px 24px rgba(0, 0, 0, 0.18); }
  .tsearch-glass { color: var(--muted); flex: none; }
  .tsearch-input { flex: 1; min-width: 0; border: 0; outline: none; background: none; color: var(--fg); font: inherit; font-size: 14px; padding: 6px 4px; user-select: text; }
  .tsearch-clear { border: 0; background: var(--hover-3, rgba(127, 127, 127, 0.25)); color: var(--muted); width: 18px; height: 18px; border-radius: 50%; line-height: 16px; font-size: 14px; padding: 0; cursor: pointer; flex: none; }
  .tsearch-nav, .tsearch-close { display: inline-flex; align-items: center; justify-content: center; width: 28px; height: 28px; border: 0; border-radius: 50%; background: none; color: var(--fg); cursor: pointer; flex: none; }
  .tsearch-nav:hover:not(:disabled), .tsearch-close:hover { background: var(--hover, rgba(127, 127, 127, 0.15)); }
  .tsearch-nav:disabled { opacity: 0.35; cursor: default; }
  .tsearch-count { min-width: 64px; text-align: center; font-size: 12px; color: var(--muted); white-space: nowrap; }
  .tsearch-list { max-height: min(60vh, 480px); overflow-y: auto; border-radius: 14px; background: var(--bg-2, var(--bg)); border: 1px solid var(--border-2, var(--border)); box-shadow: 0 10px 32px rgba(0, 0, 0, 0.22); padding: 4px; }
  .tsearch-hit { display: flex; flex-direction: column; gap: 2px; width: 100%; text-align: left; border: 0; background: none; color: var(--fg); padding: 8px 10px; border-radius: 10px; cursor: pointer; font: inherit; }
  .tsearch-hit.sel { background: color-mix(in srgb, var(--accent) 18%, transparent); }
  .tsearch-hit-top { display: flex; justify-content: space-between; gap: 8px; font-size: 12px; }
  .tsearch-role { color: var(--accent); font-weight: 600; }
  .tsearch-time { color: var(--muted); }
  .tsearch-snip { font-size: 13px; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; word-break: break-word; }
  .tsearch-snip mark { background: color-mix(in srgb, var(--accent) 35%, transparent); color: inherit; border-radius: 3px; }
</style>
