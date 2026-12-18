// Pure rules for the Permissions dialog's "servers saved on <server>" list.
// Lists are token-free ServerInfo rows; matching is by normalized URL, the
// same key servers.rs dedupes on.

export interface SavedServerRow {
  id: string;
  url: string;
  name: string;
}

export function normalizeServerUrl(url: string): string {
  return url.trim().replace(/\/+$/, "").toLowerCase();
}

/** Host[:port] shown next to a name (never anything secret). */
export function serverHost(url: string): string {
  const u = url.trim().replace(/\/+$/, "");
  const i = u.indexOf("://");
  return i >= 0 ? u.slice(i + 3) : u;
}

/** This app's saved servers the session's server lacks. The session's own
 *  server is excluded (it can't target itself). */
export function addableServers(client: SavedServerRow[], onServer: SavedServerRow[], targetId: string | null): SavedServerRow[] {
  const have = new Set(onServer.map((s) => normalizeServerUrl(s.url)));
  const target = client.find((s) => s.id === targetId);
  if (target) have.add(normalizeServerUrl(target.url));
  return client.filter((s) => s.id !== targetId && !have.has(normalizeServerUrl(s.url)));
}

export function remotePermissionText(serverName: string, remote: boolean): string {
  return remote ? `Servers saved on ${serverName} (where this session runs)` : "Servers saved on this computer (where this session runs)";
}

export const NO_SAVED_SERVERS = "This server has no saved servers, so this permission does nothing yet.";
