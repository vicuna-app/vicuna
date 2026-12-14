// Per-workspace MCP/skill defaults ("Set workspace default"): stored on the
// backend in ~/vicuna/config/workspace-defaults.json. New Work sessions in a
// folder start from the global default overlaid with that folder's entry.

export interface WorkspaceDefaults {
  mcp?: Record<string, boolean>;
  skills?: Record<string, boolean>;
}

// same rule as sidebar.ts isNoWorkspacePath (kept import-free for node tests)
const SCRATCH = /\/vicuna\/scratch\/[A-Za-z0-9_-]{1,64}$/;

/** A workspace that can carry defaults (not empty, not "No workspace"). */
export function hasWorkspace(workspace?: string | null): workspace is string {
  const w = (workspace ?? "").trim().replace(/[\\/]+$/, "");
  return w !== "" && w !== "~" && w !== "/" && w !== "none" && !w.startsWith("__") && !SCRATCH.test(w.replace(/\\/g, "/"));
}

export async function getWorkspaceDefaults(workspace?: string | null): Promise<WorkspaceDefaults> {
  if (!hasWorkspace(workspace)) return {};
  try {
    const { invokeOrBridge } = await import("./bridge");
    return (await invokeOrBridge<WorkspaceDefaults>("workspace_defaults_get", { workspace })) ?? {};
  } catch {
    // older server without the action: global defaults only
    return {};
  }
}

export async function saveMcpWorkspaceDefaults(workspace: string, enabled: Record<string, boolean>): Promise<WorkspaceDefaults> {
  const { invokeOrBridge } = await import("./bridge");
  return invokeOrBridge<WorkspaceDefaults>("mcp_set_workspace_defaults", { workspace, enabled });
}

export async function saveSkillWorkspaceDefaults(workspace: string, skillsEnabled: Record<string, boolean>): Promise<WorkspaceDefaults> {
  const { invokeOrBridge } = await import("./bridge");
  return invokeOrBridge<WorkspaceDefaults>("skills_set_workspace_defaults", { workspace, skillsEnabled });
}

/** Tooltip for the "Set workspace default" button. */
export function workspaceDefaultTitle(kind: "MCP servers" | "skills", workspace?: string | null): string {
  if (!hasWorkspace(workspace)) return "This session has no workspace, so there is nothing to set a workspace default for.";
  return `Save these ${kind} switches as the default for new Work sessions in ${workspace} only. Other folders keep the global default.`;
}
