/** Window ms after an Esc press in which a fullscreen exit counts as caused by it. */
export const ESC_EXIT_WINDOW_MS = 1500;

/** Open things an Esc press closes: dialogs, backdrops, menus, pickers. */
export const ESC_OWNERS =
  '[aria-modal="true"], [role="dialog"], [class*="backdrop"]:not(.composer-backdrop), .ctx-menu, .mention-menu, .ws-menu, .sched-menu';

/** Pure rule: re-enter fullscreen when the window left it right after Esc. */
export function shouldRestoreFullscreen(wasFull: boolean, isFull: boolean, msSinceEsc: number): boolean {
  return wasFull && !isFull && msSinceEsc >= 0 && msSinceEsc < ESC_EXIT_WINDOW_MS;
}

/**
 * macOS desktop: Esc in a fullscreen window also makes AppKit leave fullscreen,
 * even when the page handled the key (closing the search palette, the image
 * lightbox, …) with preventDefault. When a popup/menu is open, Esc belongs to
 * it: the key is cancelled and a fullscreen exit right after it is undone.
 * With nothing open, Esc still leaves fullscreen.
 */
export async function installEscFullscreenGuard(mac: boolean): Promise<() => void> {
  if (!mac || !("__TAURI_INTERNALS__" in window)) return () => {};
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  const w = getCurrentWindow();
  // only an Esc that closes something keeps fullscreen; a bare Esc with
  // nothing open leaves fullscreen as macOS normally does
  let lastEsc = -Infinity;
  let consumed = false;
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    consumed = !!document.querySelector(ESC_OWNERS);
    if (consumed) lastEsc = Date.now();
  };
  window.addEventListener("keydown", onKey, true);
  // last stop (window, bubble phase): page handlers have already seen the key,
  // so cancelling here can't hide Esc from the editor's Vim mode etc.
  const cancelEsc = (e: KeyboardEvent) => {
    if (e.key === "Escape" && consumed && !e.defaultPrevented) e.preventDefault();
  };
  window.addEventListener("keydown", cancelEsc);
  let full = await w.isFullscreen().catch(() => false);
  const unlisten = await w.onResized(async () => {
    const now = await w.isFullscreen().catch(() => full);
    if (shouldRestoreFullscreen(full, now, Date.now() - lastEsc)) {
      lastEsc = -Infinity;
      await w.setFullscreen(true).catch(() => {});
      return;
    }
    full = now;
  });
  return () => {
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("keydown", cancelEsc);
    unlisten();
  };
}
