import { test } from "node:test";
import assert from "node:assert/strict";
import { shouldRestoreFullscreen } from "../src/lib/escFullscreenGuard.ts";

test("restores only a fullscreen exit right after Esc", () => {
  assert.equal(shouldRestoreFullscreen(true, false, 100), true);
  assert.equal(shouldRestoreFullscreen(true, false, 5000), false);
  assert.equal(shouldRestoreFullscreen(false, false, 100), false);
  assert.equal(shouldRestoreFullscreen(true, true, 100), false);
});
