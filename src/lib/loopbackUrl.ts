// A remote server window opening a `localhost:<port>` link (Browser tab's
// open-in-browser, links in agent replies): the link names the SERVER's
// loopback, which this machine can't reach. The server puts the port on the
// tailnet (`port_expose`) and the link is rewritten onto that origin.

const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "::1"]);

function isLoopbackHost(host: string): boolean {
  const h = host.toLowerCase();
  return LOOPBACK_HOSTS.has(h) || h.endsWith(".localhost") || /^127\.\d+\.\d+\.\d+$/.test(h);
}

/** The port an http(s) loopback URL points at, else null. */
export function loopbackPort(url: string): number | null {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return null;
  }
  if (u.protocol !== "http:" && u.protocol !== "https:") return null;
  if (!isLoopbackHost(u.hostname)) return null;
  const port = u.port ? Number(u.port) : u.protocol === "https:" ? 443 : 80;
  return Number.isInteger(port) && port > 0 && port < 65536 ? port : null;
}

/** `url` with its scheme/host/port replaced by `origin`; path, query and
 *  fragment kept. */
export function withOrigin(url: string, origin: string): string {
  const u = new URL(url);
  const o = new URL(origin);
  return o.origin + u.pathname + u.search + u.hash;
}

/** Fallback when the server can't expose the port: the server's own host
 *  with the link's port (works only for dev servers bound to all
 *  interfaces). `serverBase` is the server window's base URL. */
export function onServerHost(url: string, serverBase: string): string | null {
  const port = loopbackPort(url);
  if (port == null) return null;
  let host: string;
  try {
    host = new URL(serverBase).hostname;
  } catch {
    return null;
  }
  if (!host || isLoopbackHost(host)) return null;
  const u = new URL(url);
  const h = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  return `${u.protocol}//${h}:${port}${u.pathname}${u.search}${u.hash}`;
}
