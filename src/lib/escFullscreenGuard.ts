/** Window ms after an Esc press in which a fullscreen exit counts as caused by it. */
export const ESC_EXIT_WINDOW_MS = 1500;

/** Pure rule: re-enter fullscreen when the window left it right after Esc. */
export function shouldRestoreFullscreen(wasFull: boolean, isFull: boolean, msSinceEsc: number): boolean {
  return wasFull && !isFull && msSinceEsc >= 0 && msSinceEsc < ESC_EXIT_WINDOW_MS;
}

/**
 * macOS desktop: Esc in a fullscreen window also makes AppKit leave fullscreen,
 * even when the page handled the key (closing the search palette, the image
 * lightbox, …) with preventDefault. Esc belongs to the app, like in Safari or
 * Chrome, so a fullscreen exit right after Esc is undone. Ctrl+Cmd+F and the
 * green button still leave fullscreen.
 */
export async function installEscFullscreenGuard(mac: boolean): Promise<() => void> {
  if (!mac || !("__TAURI_INTERNALS__" in window)) return () => {};
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  const w = getCurrentWindow();
  let lastEsc = -Infinity;
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") lastEsc = Date.now();
  };
  window.addEventListener("keydown", onKey, true);
  // last stop (window, bubble phase): every page handler has already seen the
  // key, so cancelling here can't hide Esc from the editor's Vim mode etc.; it
  // only stops macOS from turning an uncancelled Esc into "leave fullscreen"
  const cancelEsc = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented) e.preventDefault();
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
