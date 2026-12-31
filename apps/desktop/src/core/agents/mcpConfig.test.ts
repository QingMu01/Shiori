import assert from "node:assert/strict";
import { test } from "node:test";

import {
  MCP_CLIENT_PRESETS,
  buildMcpConfigDocument,
  buildMcpHttpConfigDocument,
  buildMcpHttpServerEntry,
  buildMcpInstallCommand,
  buildMcpServerEntry,
  buildWorkspaceMcpConfigDocument,
  buildWorkspaceMcpServerEntry,
  findMcpClientPreset,
  mcpServerKeyForProfile,
  maskTokenInConfig,
  mergeMcpConfigJson,
  needsExplicitRuntimeDir,
  suggestAgentName,
  suggestPrincipalId,
  workspaceServerKey,
} from "./mcpConfig.ts";

const input = {
  mcpBin: "/opt/shiori/bin/shiori-mcp",
  libraryDir: "/home/user/Shiori/Assets",
  principalId: "agent-helper",
  displayName: "素材助手",
  clientName: "DSH",
};

test("client presets expose DSH and generic MCP without third-party brand names", () => {
  const labels = MCP_CLIENT_PRESETS.map((preset) => preset.label);
  assert.ok(labels.includes("DSH"));
  assert.ok(labels.includes("通用 MCP 客户端"));
  assert.equal(findMcpClientPreset("dsh")?.configFormat, "mcpServers");
  assert.equal(findMcpClientPreset("generic")?.supportsJsonMerge, true);
  for (const preset of MCP_CLIENT_PRESETS) {
    assert.equal(/claude|cursor/i.test(JSON.stringify(preset)), false);
  }
});

test("server entries carry exact env keys and never a session token", () => {
  const entry = buildMcpServerEntry(input);
  assert.deepEqual(entry, {
    command: "/opt/shiori/bin/shiori-mcp",
    args: [],
    env: {
      SHIORI_LIBRARY_DIR: "/home/user/Shiori/Assets",
      SHIORI_PRINCIPAL_ID: "agent-helper",
      SHIORI_PRINCIPAL_DISPLAY_NAME: "素材助手",
      SHIORI_CLIENT_NAME: "DSH",
      SHIORI_ADAPTER: "mcp",
    },
  });
  assert.equal("SHIORI_SESSION_TOKEN" in entry.env, false);
  const minimal = buildMcpServerEntry({
    mcpBin: "C:\\Program Files\\Shiori\\shiori-mcp.exe",
    libraryDir: "C:\\Users\\me\\Documents\\Shiori\\Assets",
    principalId: "agent-a",
  });
  assert.deepEqual(Object.keys(minimal.env), ["SHIORI_LIBRARY_DIR", "SHIORI_PRINCIPAL_ID", "SHIORI_ADAPTER"]);
  assert.equal(minimal.command, "C:\\Program Files\\Shiori\\shiori-mcp.exe");
});

test("config documents are pretty mcpServers JSON without tokens", () => {
  const result = buildMcpConfigDocument(input);
  assert.equal(result.serverKey, "shiori");
  assert.deepEqual(result.document.mcpServers.shiori, buildMcpServerEntry(input));
  assert.equal(result.jsonText, `${JSON.stringify(result.document, null, 2)}\n`);
  assert.equal(result.jsonText.includes("TOKEN"), false);
  const custom = buildMcpConfigDocument(input, "  local  ");
  assert.equal(custom.serverKey, "local");
  assert.ok(custom.document.mcpServers.local);
});

test("install command prefixes env and never includes a token", () => {
  const command = buildMcpInstallCommand(input);
  assert.match(command, /^SHIORI_LIBRARY_DIR='\/home\/user\/Shiori\/Assets' /);
  assert.match(command, /SHIORI_ADAPTER='mcp'/);
  assert.match(command, /'\/opt\/shiori\/bin\/shiori-mcp'$/);
  assert.equal(command.includes("SHIORI_SESSION_TOKEN"), false);
  assert.equal(command.includes("SHIORI_RUNTIME_DIR"), false);
  const quoted = buildMcpInstallCommand({ ...input, displayName: "O'Reilly" });
  assert.match(quoted, /SHIORI_PRINCIPAL_DISPLAY_NAME='O'\\''Reilly'/);
});

test("HTTP server entries carry url and bearer header and can be masked in previews", () => {
  const token = "shiori_session_secret";
  const entry = buildMcpHttpServerEntry({
    url: "http://127.0.0.1:39123/mcp",
    token,
  });
  assert.deepEqual(entry, {
    type: "http",
    url: "http://127.0.0.1:39123/mcp",
    headers: { Authorization: `Bearer ${token}` },
  });
  const doc = buildMcpHttpConfigDocument({ url: entry.url, token }, "local");
  assert.equal(doc.serverKey, "local");
  assert.deepEqual(doc.document.mcpServers.local, entry);
  assert.ok(doc.jsonText.includes(token));
  assert.equal(maskTokenInConfig(doc.jsonText, token).includes(token), false);
  assert.match(maskTokenInConfig(doc.jsonText, token), /Bearer ••••••••/);
  const merged = mergeMcpConfigJson(
    JSON.stringify({ theme: "dark", mcpServers: { other: { command: "/bin/other" } } }),
    "shiori",
    entry,
  );
  assert.equal(merged.error, undefined);
  const parsed = JSON.parse(merged.text) as { mcpServers: Record<string, { type?: string; url?: string }> };
  assert.equal(parsed.mcpServers.other.type, undefined);
  assert.equal(parsed.mcpServers.shiori.type, "http");
  assert.equal(parsed.mcpServers.shiori.url, entry.url);
});

test("explicit runtime is only added for custom desktop runtime directories", () => {
  assert.equal(needsExplicitRuntimeDir("/run/user/1000/shiori", "/run/user/1000/shiori"), false);
  assert.equal(needsExplicitRuntimeDir("/run/user/1000/shiori/", "/run/user/1000/shiori"), false);
  assert.equal(needsExplicitRuntimeDir("/custom/runtime", "/run/user/1000/shiori"), true);
  assert.equal(needsExplicitRuntimeDir("", "/run/user/1000/shiori"), false);
  assert.equal(needsExplicitRuntimeDir("/custom/runtime", ""), true);
  const entry = buildMcpServerEntry({ ...input, runtimeDir: "/custom/runtime" });
  assert.deepEqual(entry.env, {
    SHIORI_LIBRARY_DIR: "/home/user/Shiori/Assets",
    SHIORI_RUNTIME_DIR: "/custom/runtime",
    SHIORI_PRINCIPAL_ID: "agent-helper",
    SHIORI_PRINCIPAL_DISPLAY_NAME: "素材助手",
    SHIORI_CLIENT_NAME: "DSH",
    SHIORI_ADAPTER: "mcp",
  });
});

test("principal id suggestion is readable, stable and unique", () => {
  assert.equal(suggestPrincipalId("Helper Bot"), "agent-helper-bot");
  assert.equal(suggestPrincipalId("素材助手"), "agent");
  assert.equal(suggestPrincipalId("素材助手", ["agent"]), "agent-2");
  assert.equal(suggestPrincipalId("Helper Bot", ["agent-helper-bot"]), "agent-helper-bot-2");
  assert.equal(suggestPrincipalId("agent-helper", ["agent-helper"]), "agent-helper-2");
  assert.equal(suggestPrincipalId("Héllo"), "agent-hello");
});

test("agent name suggestion is friendly and unique", () => {
  assert.equal(suggestAgentName(), "智能体");
  assert.equal(suggestAgentName("DSH"), "DSH 智能体");
  assert.equal(suggestAgentName("DSH", ["DSH 智能体"]), "DSH 智能体 2");
  assert.equal(suggestAgentName("DSH", ["DSH 智能体", "DSH 智能体 2"]), "DSH 智能体 3");
});

test("merge preserves other servers and top-level keys", () => {
  const entry = buildMcpServerEntry(input);
  const existing = JSON.stringify(
    {
      theme: "dark",
      mcpServers: {
        other: { command: "/bin/other", args: ["--stdio"], env: {} },
      },
    },
    null,
    2,
  );
  const merged = mergeMcpConfigJson(existing, "shiori", entry);
  assert.equal(merged.error, undefined);
  assert.equal(merged.created, false);
  assert.equal(merged.changed, true);
  const parsed = JSON.parse(merged.text) as {
    theme: string;
    mcpServers: Record<string, { command: string }>;
  };
  assert.equal(parsed.theme, "dark");
  assert.equal(parsed.mcpServers.other.command, "/bin/other");
  assert.equal(parsed.mcpServers.shiori.command, "/opt/shiori/bin/shiori-mcp");
  assert.ok(merged.text.endsWith("\n"));
});

test("merge reports unchanged entries and new documents", () => {
  const entry = buildMcpServerEntry(input);
  const fresh = mergeMcpConfigJson("", "shiori", entry);
  assert.equal(fresh.created, true);
  assert.equal(fresh.changed, true);
  assert.deepEqual(JSON.parse(fresh.text), { mcpServers: { shiori: entry } });

  const again = mergeMcpConfigJson(fresh.text, "shiori", entry);
  assert.equal(again.created, false);
  assert.equal(again.changed, false);

  const addedRoot = mergeMcpConfigJson('{"theme":"light"}', "shiori", entry);
  assert.equal(addedRoot.created, false);
  assert.equal(addedRoot.changed, true);
  assert.equal(JSON.parse(addedRoot.text).theme, "light");
});

test("merge rejects invalid JSON and non-object roots", () => {
  const entry = buildMcpServerEntry(input);
  const invalid = mergeMcpConfigJson("{not json", "shiori", entry);
  assert.match(invalid.error ?? "", /不是合法的 JSON/);
  assert.equal(invalid.changed, false);
  assert.equal(invalid.text, "{not json");

  const arrayRoot = mergeMcpConfigJson("[]", "shiori", entry);
  assert.match(arrayRoot.error ?? "", /根节点/);
  const badServers = mergeMcpConfigJson('{"mcpServers":[]}', "shiori", entry);
  assert.match(badServers.error ?? "", /mcpServers/);
});


test("workspace stdio entries carry workspace and hub dir but no library, runtime or token", () => {
  const entry = buildWorkspaceMcpServerEntry({
    mcpBin: "/opt/shiori/bin/shiori-mcp",
    workspaceId: "ws-main",
    hubDir: "/home/user/.local/state/shiori-hub",
    principalId: "agent-helper",
    displayName: "素材助手",
    clientName: "dsh",
  });
  assert.deepEqual(entry, {
    command: "/opt/shiori/bin/shiori-mcp",
    args: [],
    env: {
      SHIORI_WORKSPACE: "ws-main",
      SHIORI_HUB_DIR: "/home/user/.local/state/shiori-hub",
      SHIORI_PRINCIPAL_ID: "agent-helper",
      SHIORI_PRINCIPAL_DISPLAY_NAME: "素材助手",
      SHIORI_CLIENT_NAME: "dsh",
      SHIORI_ADAPTER: "mcp",
    },
  });
  for (const forbidden of ["SHIORI_LIBRARY_DIR", "SHIORI_RUNTIME_DIR", "SHIORI_SESSION_TOKEN"]) {
    assert.equal(forbidden in entry.env, false, forbidden);
  }
  const minimal = buildWorkspaceMcpServerEntry({
    mcpBin: "shiori-mcp",
    workspaceId: " ws-min ",
    principalId: "agent-a",
  });
  assert.deepEqual(Object.keys(minimal.env), ["SHIORI_WORKSPACE", "SHIORI_PRINCIPAL_ID", "SHIORI_ADAPTER"]);
  assert.equal(minimal.env.SHIORI_WORKSPACE, "ws-min");
});

test("workspace server keys are unique per workspace/agent and never overwrite shiori", () => {
  const keyA = workspaceServerKey("ws-main", "agent-helper");
  const keyB = workspaceServerKey("ws-other", "agent-helper");
  const keyC = workspaceServerKey("ws-main", "agent-other");
  assert.equal(keyA, workspaceServerKey("ws-main", "agent-helper"));
  assert.notEqual(keyA, "shiori");
  assert.notEqual(keyA, keyB);
  assert.notEqual(keyA, keyC);
  assert.notEqual(keyB, keyC);
  assert.match(keyA, /^[a-z0-9-]+$/);
  assert.equal(workspaceServerKey(" 素材 工作区 ", "助手"), "shiori-workspace");
  assert.equal(workspaceServerKey("ws-main", "助手"), "shiori-ws-main");
  assert.equal(mcpServerKeyForProfile(null, "agent-helper"), "shiori");
  assert.equal(mcpServerKeyForProfile(undefined, "agent-helper", "local"), "local");
  assert.equal(mcpServerKeyForProfile("ws-main", "agent-helper"), keyA);

  const doc = buildWorkspaceMcpConfigDocument({
    mcpBin: "shiori-mcp",
    workspaceId: "ws-main",
    hubDir: "/hub",
    principalId: "agent-helper",
  });
  assert.equal(doc.serverKey, keyA);
  assert.deepEqual(Object.keys(doc.document.mcpServers), [keyA]);
  assert.equal(doc.jsonText.includes("SHIORI_LIBRARY_DIR"), false);
  assert.equal(doc.jsonText.includes("TOKEN"), false);

  const merged = mergeMcpConfigJson(
    JSON.stringify({ mcpServers: { shiori: { command: "/bin/legacy", args: [], env: {} } } }),
    doc.serverKey,
    doc.document.mcpServers[doc.serverKey],
  );
  const parsed = JSON.parse(merged.text) as { mcpServers: Record<string, unknown> };
  assert.ok(parsed.mcpServers.shiori, "legacy shiori entry remains intact");
  assert.ok(parsed.mcpServers[doc.serverKey], "workspace entry is added under its own key");
});


test("workspace server key stays aligned between config document and install payload", () => {
  const input = {
    mcpBin: "/opt/shiori/bin/shiori-mcp",
    workspaceId: "ws-main",
    hubDir: "/home/user/.local/state/shiori-hub",
    principalId: "agent-helper",
  };
  const doc = buildWorkspaceMcpConfigDocument(input);
  assert.equal(doc.serverKey, workspaceServerKey("ws-main", "agent-helper"));
  assert.equal(mcpServerKeyForProfile("ws-main", "agent-helper"), doc.serverKey);
  const entry = doc.document.mcpServers[doc.serverKey];
  const merged = mergeMcpConfigJson(
    JSON.stringify({
      mcpServers: {
        shiori: buildMcpServerEntry({
          mcpBin: "/opt/shiori/bin/shiori-mcp",
          libraryDir: "/libs/legacy",
          principalId: "agent-helper",
        }),
      },
    }),
    doc.serverKey,
    entry,
  );
  const parsed = JSON.parse(merged.text) as { mcpServers: Record<string, { env?: Record<string, string> }> };
  assert.equal(parsed.mcpServers.shiori.env?.SHIORI_LIBRARY_DIR, "/libs/legacy");
  assert.equal(parsed.mcpServers[doc.serverKey].env?.SHIORI_WORKSPACE, "ws-main");
  assert.equal(parsed.mcpServers[doc.serverKey].env?.SHIORI_HUB_DIR, "/home/user/.local/state/shiori-hub");
});
