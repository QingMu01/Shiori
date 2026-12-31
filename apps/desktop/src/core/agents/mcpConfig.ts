/**
 * Pure MCP client presets, stdio configuration and JSON merge helpers. The
 * stdio entry points shiori-mcp at the user's library directory; the adapter
 * manages its runtime directory and starts/reuses Core itself. Entries never
 * contain session tokens: shiori-mcp opens its own read-only session.
 */

export interface McpClientPreset {
  id: string;
  label: string;
  description: string;
  configFormat: string;
  guidance: string;
  configPathHint?: string;
  supportsJsonMerge?: boolean;
}

export const MCP_CLIENT_PRESETS: readonly McpClientPreset[] = [
  {
    id: "dsh",
    label: "DSH",
    description: "开源 AI 智能体示例：通过本地 stdio 或回环 HTTP MCP 连接素材库。",
    configFormat: "mcpServers",
    guidance: "在 DSH 的 MCP 配置文件中加入下方 mcpServers 条目；写入现有文件前会先备份原配置。",
    supportsJsonMerge: true,
  },
  {
    id: "generic",
    label: "通用 MCP 客户端",
    description: "支持本地 stdio 或 HTTP MCP 的客户端（使用标准 mcpServers JSON 配置）。",
    configFormat: "mcpServers",
    guidance: "将下方 JSON 合并到客户端的 mcpServers 配置中；若客户端不使用 JSON，请按说明分别填写连接参数。",
    supportsJsonMerge: true,
  },
];

export function findMcpClientPreset(id: string): McpClientPreset | undefined {
  return MCP_CLIENT_PRESETS.find((preset) => preset.id === id);
}

export interface McpServerEntryInput {
  mcpBin: string;
  libraryDir: string;
  /** Only needed when Core runs in a non-default runtime directory. */
  runtimeDir?: string;
  principalId: string;
  displayName?: string;
  clientName?: string;
}

function normalizeRuntimePath(value: string): string {
  return value.trim().replace(/[\\/]+$/, "").replace(/\\/g, "/");
}

/**
 * Library-first configs omit the runtime directory so users only supply the
 * library they own. When the desktop is connected to a Core on a custom
 * runtime, the generated config must pin that runtime to reach the same Core.
 */
export function needsExplicitRuntimeDir(
  activeRuntimeDir?: string,
  defaultRuntimeDir?: string,
): boolean {
  const active = (activeRuntimeDir ?? "").trim();
  if (!active) return false;
  const fallback = (defaultRuntimeDir ?? "").trim();
  if (!fallback) return true;
  return normalizeRuntimePath(active) !== normalizeRuntimePath(fallback);
}

export interface McpServerEntry {
  command: string;
  args: string[];
  env: Record<string, string>;
}

export interface McpConfigDocument {
  mcpServers: Record<string, McpServerConfigEntry>;
}

export interface McpHttpServerEntry {
  type: "http";
  url: string;
  headers: Record<string, string>;
}

export type McpServerConfigEntry = McpServerEntry | McpHttpServerEntry;

export interface McpHttpConfigInput {
  url: string;
  token: string;
}

function slugify(value: string): string {
  const normalized = value
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase();
  return normalized
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 32)
    .replace(/-+$/g, "");
}

/** Stable readable `agent-...` principal id, with `-2`, `-3`... when taken. */
export function suggestPrincipalId(name: string, existingIds: readonly string[] = []): string {
  const slug = slugify(name ?? "");
  let base: string;
  if (!slug) base = "agent";
  else if (slug === "agent" || slug.startsWith("agent-")) base = slug;
  else base = `agent-${slug}`;
  const taken = new Set(existingIds.map((id) => id.trim()).filter(Boolean));
  if (!taken.has(base)) return base;
  let suffix = 2;
  while (taken.has(`${base}-${suffix}`)) suffix += 1;
  return `${base}-${suffix}`;
}

/** Friendly default name for the connect wizard, unique among existing profiles. */
export function suggestAgentName(
  clientLabel?: string,
  existingNames: readonly string[] = [],
): string {
  const label = (clientLabel ?? "").trim();
  const base = label ? `${label} 智能体` : "智能体";
  const taken = new Set(existingNames.map((name) => name.trim()).filter(Boolean));
  if (!taken.has(base)) return base;
  let suffix = 2;
  while (taken.has(`${base} ${suffix}`)) suffix += 1;
  return `${base} ${suffix}`;
}

export function buildMcpServerEntry(input: McpServerEntryInput): McpServerEntry {
  const env: Record<string, string> = {
    SHIORI_LIBRARY_DIR: input.libraryDir.trim(),
  };
  const runtimeDir = input.runtimeDir?.trim();
  if (runtimeDir) env.SHIORI_RUNTIME_DIR = runtimeDir;
  env.SHIORI_PRINCIPAL_ID = input.principalId.trim();
  const displayName = input.displayName?.trim();
  if (displayName) env.SHIORI_PRINCIPAL_DISPLAY_NAME = displayName;
  const clientName = input.clientName?.trim();
  if (clientName) env.SHIORI_CLIENT_NAME = clientName;
  env.SHIORI_ADAPTER = "mcp";
  return {
    command: input.mcpBin.trim(),
    args: [],
    env,
  };
}

export function buildMcpConfigDocument(
  input: McpServerEntryInput,
  serverKey = "shiori",
): { serverKey: string; document: McpConfigDocument; jsonText: string } {
  const key = serverKey.trim() || "shiori";
  const entry = buildMcpServerEntry(input);
  const document: McpConfigDocument = { mcpServers: { [key]: entry } };
  return {
    serverKey: key,
    document,
    jsonText: `${JSON.stringify(document, null, 2)}\n`,
  };
}

export function buildMcpHttpServerEntry(input: McpHttpConfigInput): McpHttpServerEntry {
  return {
    type: "http",
    url: input.url.trim(),
    headers: {
      Authorization: `Bearer ${input.token.trim()}`,
    },
  };
}

export function buildMcpHttpConfigDocument(
  input: McpHttpConfigInput,
  serverKey = "shiori",
): { serverKey: string; document: McpConfigDocument; jsonText: string } {
  const key = serverKey.trim() || "shiori";
  const entry = buildMcpHttpServerEntry(input);
  const document: McpConfigDocument = { mcpServers: { [key]: entry } };
  return {
    serverKey: key,
    document,
    jsonText: `${JSON.stringify(document, null, 2)}\n`,
  };
}

/** Hides a bearer token in a preview string without altering the written config. */
export function maskTokenInConfig(text: string, token: string): string {
  const trimmed = token.trim();
  if (!trimmed) return text;
  return text.split(trimmed).join("••••••••");
}

function shellQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/**
 * A POSIX-shell stdio invocation for clients that take environment variables
 * as a command prefix; JSON clients should use `buildMcpConfigDocument`.
 */
export function buildMcpInstallCommand(
  input: McpServerEntryInput,
  _preset?: McpClientPreset | string,
): string {
  const entry = buildMcpServerEntry(input);
  const envPrefix = Object.entries(entry.env)
    .map(([key, value]) => `${key}=${shellQuote(value)}`)
    .join(" ");
  const command = [shellQuote(entry.command), ...entry.args.map(shellQuote)].join(" ");
  return `${envPrefix} ${command}`;
}

export interface McpConfigMergeResult {
  text: string;
  changed: boolean;
  created: boolean;
  error?: string;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function jsonEqual(left: unknown, right: unknown): boolean {
  if (Object.is(left, right)) return true;
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length && left.every((item, index) => jsonEqual(item, right[index]));
  }
  if (isPlainObject(left) && isPlainObject(right)) {
    const leftKeys = Object.keys(left);
    const rightKeys = Object.keys(right);
    if (leftKeys.length !== rightKeys.length) return false;
    return leftKeys.every((key) => Object.prototype.hasOwnProperty.call(right, key) && jsonEqual(left[key], right[key]));
  }
  return false;
}

/**
 * Previews merging one server entry into a client's `mcpServers` JSON while
 * keeping every other key and server. Invalid roots return an `error` instead
 * of throwing so the dialog can show it beside the preview.
 */
export function mergeMcpConfigJson(
  existingText: string,
  serverKey: string,
  entry: McpServerConfigEntry,
): McpConfigMergeResult {
  const key = serverKey.trim() || "shiori";
  const source = existingText ?? "";
  if (!source.trim()) {
    const document: McpConfigDocument = { mcpServers: { [key]: entry } };
    return {
      text: `${JSON.stringify(document, null, 2)}\n`,
      changed: true,
      created: true,
    };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(source);
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    return { text: source, changed: false, created: false, error: `现有配置不是合法的 JSON：${detail}` };
  }
  if (!isPlainObject(parsed)) {
    return { text: source, changed: false, created: false, error: "现有配置的根节点必须是 JSON 对象。" };
  }
  let servers: Record<string, unknown>;
  if (parsed.mcpServers === undefined) {
    servers = {};
  } else if (isPlainObject(parsed.mcpServers)) {
    servers = { ...parsed.mcpServers };
  } else {
    return { text: source, changed: false, created: false, error: "现有配置中的 mcpServers 必须是 JSON 对象。" };
  }
  const existed = Object.prototype.hasOwnProperty.call(servers, key);
  const unchanged = existed && jsonEqual(servers[key], entry);
  servers[key] = entry;
  const document = { ...parsed, mcpServers: servers };
  return {
    text: `${JSON.stringify(document, null, 2)}\n`,
    changed: !unchanged,
    created: false,
  };
}

// --- workspace mode (0.4.0) --------------------------------------------------

export interface McpWorkspaceEntryInput {
  mcpBin: string;
  workspaceId: string;
  /** Hub state directory; omitted when the platform default should be used. */
  hubDir?: string;
  principalId: string;
  displayName?: string;
  clientName?: string;
}

/**
 * Workspace-mode stdio entry. It never carries SHIORI_LIBRARY_DIR,
 * SHIORI_RUNTIME_DIR or a session token: the adapter resolves workspace member
 * libraries from Hub state and opens read-only sessions per library on demand.
 */
export function buildWorkspaceMcpServerEntry(input: McpWorkspaceEntryInput): McpServerEntry {
  const env: Record<string, string> = {
    SHIORI_WORKSPACE: input.workspaceId.trim(),
  };
  const hubDir = input.hubDir?.trim();
  if (hubDir) env.SHIORI_HUB_DIR = hubDir;
  env.SHIORI_PRINCIPAL_ID = input.principalId.trim();
  const displayName = input.displayName?.trim();
  if (displayName) env.SHIORI_PRINCIPAL_DISPLAY_NAME = displayName;
  const clientName = input.clientName?.trim();
  if (clientName) env.SHIORI_CLIENT_NAME = clientName;
  env.SHIORI_ADAPTER = "mcp";
  return {
    command: input.mcpBin.trim(),
    args: [],
    env,
  };
}

/**
 * Deterministic mcpServers key for a workspace agent. Including both the
 * workspace and principal keeps multiple workspaces/agents from overwriting
 * each other or the legacy `shiori` entry.
 */
export function workspaceServerKey(workspaceId: string, principalId?: string): string {
  const workspace = slugify(workspaceId ?? "") || "workspace";
  const principal = slugify(principalId ?? "");
  const base = principal ? `shiori-${workspace}-${principal}` : `shiori-${workspace}`;
  return base.slice(0, 64).replace(/-+$/g, "") || "shiori-workspace";
}

export function mcpServerKeyForProfile(
  workspaceId: string | null | undefined,
  principalId?: string,
  fallback = "shiori",
): string {
  const workspace = (workspaceId ?? "").trim();
  if (!workspace) return fallback.trim() || "shiori";
  return workspaceServerKey(workspace, principalId);
}

export function buildWorkspaceMcpConfigDocument(
  input: McpWorkspaceEntryInput,
  serverKey?: string,
): { serverKey: string; document: McpConfigDocument; jsonText: string } {
  const key = (serverKey?.trim() || workspaceServerKey(input.workspaceId, input.principalId));
  const entry = buildWorkspaceMcpServerEntry(input);
  const document: McpConfigDocument = { mcpServers: { [key]: entry } };
  return {
    serverKey: key,
    document,
    jsonText: `${JSON.stringify(document, null, 2)}\n`,
  };
}
