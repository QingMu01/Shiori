#!/usr/bin/env node
// 校验发布版本、契约版本、库 schema、MCP 工具面与 Tauri 依赖 major/minor 是否对齐。
//
// 用法：
//   node scripts/check-versions.mjs [--json] [--root DIR]

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_PATH = fileURLToPath(import.meta.url);
export const REPO_ROOT = path.resolve(path.dirname(SCRIPT_PATH), "..");

const EXPECTED_TOOL_COUNT = 21;
const EXPECTED_TIER_COUNTS = {
  read_only: 13,
  metadata_write: 15,
  full_content_write: 21,
};

function readText(root, relativePath, errors) {
  const absolute = path.join(root, relativePath);
  try {
    return fs.readFileSync(absolute, "utf8");
  } catch (error) {
    errors.push(`无法读取 ${relativePath}: ${error.message}`);
    return null;
  }
}

function parseHeaderVersion(text) {
  if (!text) {
    return null;
  }
  const head = text.split(/\r?\n/).slice(0, 48).join("\n");
  const match = /^\|\s*版本\s*\|\s*(v\d+(?:\.\d+)*)\s*\|/m.exec(head);
  return match ? match[1] : null;
}

function parseTauriReferenceVersion(text, label) {
  if (!text) {
    return null;
  }
  const line = text.split(/\r?\n/).find((candidate) => candidate.includes(label));
  if (!line) {
    return null;
  }
  const match = new RegExp(`${label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*(v\\d+(?:\\.\\d+)*)`).exec(
    line,
  );
  return match ? match[1] : null;
}

function parseMajorMinor(versionText) {
  if (!versionText) {
    return null;
  }
  const cleaned = String(versionText).trim().replace(/^[~^=<>=\s]+/, "");
  const match = /^(\d+)\.(\d+)/.exec(cleaned);
  return match ? `${match[1]}.${match[2]}` : null;
}

function parseMemberVersion(cargoText) {
  if (!cargoText) {
    return { kind: "missing", value: null };
  }
  const packageMatch = /\[package\]([\s\S]*?)(?:\r?\n\[|\s*$)/.exec(cargoText);
  const section = packageMatch ? packageMatch[1] : cargoText;
  if (/^\s*version\.workspace\s*=\s*true\s*$/m.test(section)) {
    return { kind: "workspace", value: null };
  }
  const explicit = /^\s*version\s*=\s*"([^"]+)"\s*$/m.exec(section);
  if (explicit) {
    return { kind: "explicit", value: explicit[1] };
  }
  return { kind: "missing", value: null };
}

export function collectVersionState(rootDir = REPO_ROOT) {
  const root = path.resolve(rootDir);
  const errors = [];
  const checks = [];
  const info = {
    version: null,
    contracts: {},
    library_schema_version: null,
    tauri: {},
    mcp_tools: { names: [], counts: {} },
    cargo_members: [],
  };

  function check(id, ok, message, extra = {}) {
    checks.push({ id, ok: Boolean(ok), message, ...extra });
    if (!ok) {
      errors.push(`${id}: ${message}`);
    }
    return Boolean(ok);
  }

  // ---- 应用版本 ----
  const rootCargoText = readText(root, "Cargo.toml", errors);
  const cargoVersion = rootCargoText
    ? /^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(rootCargoText)?.[1] ?? null
    : null;
  check(
    "cargo_workspace_version",
    Boolean(cargoVersion),
    cargoVersion ? `Cargo workspace 版本 = ${cargoVersion}` : "无法解析 Cargo.toml [workspace.package].version",
    { actual: cargoVersion },
  );

  let packageJson = null;
  let packageJsonText = readText(root, "apps/desktop/package.json", errors);
  if (packageJsonText) {
    try {
      packageJson = JSON.parse(packageJsonText);
    } catch (error) {
      errors.push(`apps/desktop/package.json 不是合法 JSON: ${error.message}`);
    }
  }
  const packageVersion = packageJson?.version ?? null;
  check(
    "desktop_package_version",
    Boolean(packageVersion) && packageVersion === cargoVersion,
    packageVersion
      ? `package.json 版本 = ${packageVersion}${packageVersion === cargoVersion ? "" : `，期望 ${cargoVersion}`}`
      : "无法解析 apps/desktop/package.json version",
    { expected: cargoVersion, actual: packageVersion },
  );

  let tauriConf = null;
  const tauriConfText = readText(root, "apps/desktop/src-tauri/tauri.conf.json", errors);
  if (tauriConfText) {
    try {
      tauriConf = JSON.parse(tauriConfText);
    } catch (error) {
      errors.push(`apps/desktop/src-tauri/tauri.conf.json 不是合法 JSON: ${error.message}`);
    }
  }
  if (tauriConf && Object.prototype.hasOwnProperty.call(tauriConf, "version")) {
    const tauriConfVersion = tauriConf.version;
    check(
      "tauri_conf_version",
      tauriConfVersion === cargoVersion,
      `tauri.conf.json 版本 = ${tauriConfVersion}${tauriConfVersion === cargoVersion ? "" : `，期望 ${cargoVersion}`}`,
      { expected: cargoVersion, actual: tauriConfVersion },
    );
  } else {
    check("tauri_conf_version", true, "tauri.conf.json 未设置 version 字段（跳过）");
  }

  const tauriCargoText = readText(root, "apps/desktop/src-tauri/Cargo.toml", errors);
  const tauriMember = parseMemberVersion(tauriCargoText);
  if (tauriMember.kind === "workspace") {
    check(
      "desktop_cargo_version",
      cargoVersion !== null,
      `apps/desktop/src-tauri/Cargo.toml 继承 workspace 版本 ${cargoVersion ?? "(未知)"}`,
      { expected: cargoVersion, actual: cargoVersion },
    );
  } else if (tauriMember.kind === "explicit") {
    check(
      "desktop_cargo_version",
      tauriMember.value === cargoVersion,
      `apps/desktop/src-tauri/Cargo.toml 版本 = ${tauriMember.value}${tauriMember.value === cargoVersion ? "" : `，期望 ${cargoVersion}`}`,
      { expected: cargoVersion, actual: tauriMember.value },
    );
  } else {
    check(
      "desktop_cargo_version",
      false,
      "无法解析 apps/desktop/src-tauri/Cargo.toml 的版本声明",
    );
  }

  // ---- workspace members ----
  const members = [];
  if (rootCargoText) {
    const membersBlock = /^members\s*=\s*\[([\s\S]*?)\]/m.exec(rootCargoText)?.[1] ?? "";
    for (const match of membersBlock.matchAll(/"([^"]+)"/g)) {
      members.push(match[1]);
    }
  }
  if (members.length === 0) {
    errors.push("Cargo.toml [workspace].members 为空或无法解析");
  }
  const memberSet = new Set(members);
  for (const member of members) {
    const memberPath = path.join(root, member, "Cargo.toml");
    const memberText = readText(root, path.posix.join(member.split(path.sep).join("/"), "Cargo.toml"), errors);
    const parsed = parseMemberVersion(memberText);
    info.cargo_members.push({ member, kind: parsed.kind, version: parsed.value });
    if (parsed.kind === "workspace") {
      check(
        `member_version:${member}`,
        cargoVersion !== null,
        `${member}: version.workspace = true（解析为 ${cargoVersion ?? "(未知)"}）`,
        { expected: cargoVersion, actual: cargoVersion },
      );
    } else if (parsed.kind === "explicit") {
      check(
        `member_version:${member}`,
        parsed.value === cargoVersion && fs.existsSync(memberPath),
        `${member}: 版本 ${parsed.value}${parsed.value === cargoVersion ? "" : `，期望 ${cargoVersion}`}`,
        { expected: cargoVersion, actual: parsed.value },
      );
    } else {
      check(`member_version:${member}`, false, `${member}: 无法解析或缺失 Cargo.toml`);
    }
  }
  const cratesDir = path.join(root, "crates");
  if (fs.existsSync(cratesDir)) {
    for (const entry of fs.readdirSync(cratesDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) {
        continue;
      }
      if (!fs.existsSync(path.join(cratesDir, entry.name, "Cargo.toml"))) {
        continue;
      }
      const relative = `crates/${entry.name}`;
      if (!memberSet.has(relative)) {
        errors.push(`crates/${entry.name}/Cargo.toml 未列入根 Cargo.toml workspace members`);
        checks.push({
          id: `crate_member_listed:${relative}`,
          ok: false,
          message: `${relative} 未列入 workspace members`,
        });
      }
    }
  }

  const pkgbuildText = readText(root, "packaging/arch/PKGBUILD", errors);
  const pkgver = pkgbuildText ? /^pkgver=(\S+)\s*$/m.exec(pkgbuildText)?.[1] ?? null : null;
  check(
    "arch_pkgbuild_pkgver",
    Boolean(pkgver) && pkgver === cargoVersion,
    pkgver
      ? `PKGBUILD pkgver = ${pkgver}${pkgver === cargoVersion ? "" : `，期望 ${cargoVersion}`}`
      : "无法解析 packaging/arch/PKGBUILD pkgver",
    { expected: cargoVersion, actual: pkgver },
  );

  info.version = cargoVersion;

  // ---- 契约与文档版本 ----
  const contractFiles = {
    core_api: "docs/contracts/core-api.md",
    mcp: "docs/contracts/mcp.md",
    design: "docs/DESIGN.md",
    implementation: "docs/IMPLEMENTATION.md",
    handbook_02_v1: "docs/handbook/02-v1.md",
    handbook_04_acceptance: "docs/handbook/04-acceptance.md",
  };
  const contractTexts = {};
  for (const [key, relativePath] of Object.entries(contractFiles)) {
    const text = readText(root, relativePath, errors);
    contractTexts[key] = text;
    const version = parseHeaderVersion(text);
    info.contracts[key] = version;
    check(
      `contract_header:${key}`,
      Boolean(version),
      version ? `${relativePath} 文头版本 = ${version}` : `${relativePath} 找不到表头“版本”字段`,
      { actual: version },
    );
  }

  const coreApiText = contractTexts.core_api;
  if (coreApiText && info.contracts.design) {
    const reference = parseTauriReferenceVersion(coreApiText.slice(0, 2000), "设计书");
    check(
      "contract_ref:core_api_design",
      reference === info.contracts.design,
      reference
        ? `core-api 引用的设计书版本 = ${reference}${reference === info.contracts.design ? "" : `，期望 ${info.contracts.design}`}`
        : "core-api 文头找不到“设计书 vX”引用",
      { expected: info.contracts.design, actual: reference },
    );
  }
  if (coreApiText && info.contracts.implementation) {
    const reference = parseTauriReferenceVersion(coreApiText.slice(0, 2000), "实现与交付计划");
    check(
      "contract_ref:core_api_implementation",
      reference === info.contracts.implementation,
      reference
        ? `core-api 引用的实现计划版本 = ${reference}${reference === info.contracts.implementation ? "" : `，期望 ${info.contracts.implementation}`}`
        : "core-api 文头找不到“实现与交付计划 vX”引用",
      { expected: info.contracts.implementation, actual: reference },
    );
  }
  if (contractTexts.mcp && info.contracts.core_api) {
    const headerSlice = contractTexts.mcp.slice(0, 2000);
    const coreApiRef = /Core API 契约\]\(\.\/core-api\.md\)\s*(v\d+(?:\.\d+)*)/.exec(headerSlice)?.[1] ?? null;
    check(
      "contract_ref:mcp_core_api",
      coreApiRef === info.contracts.core_api,
      coreApiRef
        ? `mcp 引用的 Core API 版本 = ${coreApiRef}${coreApiRef === info.contracts.core_api ? "" : `，期望 ${info.contracts.core_api}`}`
        : "mcp 文头找不到 Core API 版本引用",
      { expected: info.contracts.core_api, actual: coreApiRef },
    );
  }

  // ---- 库 schema 版本 ----
  const dbText = readText(root, "crates/shiori-core/src/storage/db.rs", errors);
  const schemaVersion = dbText
    ? Number(/pub\s+const\s+CURRENT_SCHEMA_VERSION\s*:\s*u32\s*=\s*(\d+)\s*;/.exec(dbText)?.[1] ?? NaN)
    : NaN;
  const hasSchema = Number.isInteger(schemaVersion);
  info.library_schema_version = hasSchema ? schemaVersion : null;
  check(
    "library_schema_db",
    hasSchema,
    hasSchema
      ? `crates/shiori-core/src/storage/db.rs CURRENT_SCHEMA_VERSION = ${schemaVersion}`
      : "无法解析 crates/shiori-core/src/storage/db.rs CURRENT_SCHEMA_VERSION",
    { actual: hasSchema ? schemaVersion : null },
  );
  if (coreApiText) {
    const contractSchema = Number(/当前契约定为\s*`?(\d+)`?/.exec(coreApiText)?.[1] ?? NaN);
    const contractHasSchema = Number.isInteger(contractSchema);
    check(
      "library_schema_contract",
      contractHasSchema && hasSchema && contractSchema === schemaVersion,
      contractHasSchema
        ? `core-api 契约 schema = ${contractSchema}${contractSchema === schemaVersion ? "" : `，实现为 ${schemaVersion}`}`
        : "core-api 契约找不到“当前契约定为 N”的库 schema 说明",
      { expected: contractSchema, actual: schemaVersion },
    );
    const serverInfoSchema = Number(/library_schema_version[^\n]*当前契约(?:为|约定为)\s*`?(\d+)`?/.exec(coreApiText)?.[1] ?? NaN);
    if (Number.isInteger(serverInfoSchema)) {
      check(
        "library_schema_server_info_contract",
        serverInfoSchema === schemaVersion,
        `core-api §8.1 server.info schema = ${serverInfoSchema}${serverInfoSchema === schemaVersion ? "" : `，实现为 ${schemaVersion}`}`,
        { expected: serverInfoSchema, actual: schemaVersion },
      );
    }
  }

  // ---- MCP 工具面与档位 ----
  const schemaText = readText(root, "crates/shiori-mcp/src/schema/defs.rs", errors);
  if (schemaText) {
    const defsStart = schemaText.indexOf("pub fn tool_defs()");
    const defsEnd = defsStart >= 0 ? schemaText.indexOf("\npub fn ", defsStart + 10) : -1;
    const block = defsStart >= 0 ? schemaText.slice(defsStart, defsEnd > defsStart ? defsEnd : undefined) : "";
    const tools = [];
    const toolRegex =
      /\bname:\s*"([a-z0-9_]+)"[\s\S]*?\bmin_tier:\s*CapabilityTier::(ReadOnly|MetadataWrite|FullContentWrite)/g;
    for (const match of block.matchAll(toolRegex)) {
      tools.push({ name: match[1], min_tier: match[2] });
    }
    const seen = new Set();
    const duplicates = [];
    for (const tool of tools) {
      if (seen.has(tool.name)) {
        duplicates.push(tool.name);
      }
      seen.add(tool.name);
    }
    const counts = {
      read_only: tools.filter((tool) => tool.min_tier === "ReadOnly").length,
      metadata_write: tools.filter(
        (tool) => tool.min_tier === "ReadOnly" || tool.min_tier === "MetadataWrite",
      ).length,
      full_content_write: tools.length,
    };
    info.mcp_tools = {
      names: tools.map((tool) => tool.name),
      counts,
      min_tier_counts: {
        read_only: tools.filter((tool) => tool.min_tier === "ReadOnly").length,
        metadata_write: tools.filter((tool) => tool.min_tier === "MetadataWrite").length,
        full_content_write: tools.filter((tool) => tool.min_tier === "FullContentWrite").length,
      },
    };
    check(
      "mcp_tool_count_source",
      tools.length === EXPECTED_TOOL_COUNT && duplicates.length === 0,
      tools.length === EXPECTED_TOOL_COUNT && duplicates.length === 0
        ? `schema/defs.rs 定义 ${tools.length} 个工具（最小档位分布 ${info.mcp_tools.min_tier_counts.read_only}/${info.mcp_tools.min_tier_counts.metadata_write}/${info.mcp_tools.min_tier_counts.full_content_write}）`
        : `schema/defs.rs 解析到 ${tools.length} 个工具，期望 ${EXPECTED_TOOL_COUNT}${duplicates.length ? `，重复: ${duplicates.join(",")}` : ""}`,
      { expected: EXPECTED_TOOL_COUNT, actual: tools.length },
    );
    for (const [tier, expected] of Object.entries(EXPECTED_TIER_COUNTS)) {
      const actual = counts[tier];
      check(
        `mcp_tier_count_source:${tier}`,
        actual === expected,
        `schema/defs.rs ${tier} 可见工具数 = ${actual}${actual === expected ? "" : `，期望 ${expected}`}`,
        { expected, actual },
      );
    }
  }

  const mcpText = contractTexts.mcp;
  if (mcpText) {
    const section3 = /^## 3\.[^\n]*\n([\s\S]*?)^## 4\./m.exec(mcpText)?.[1] ?? "";
    const contractNames = [];
    for (const match of section3.matchAll(/^### 3\.\d+\s+`([a-z0-9_]+)`/gm)) {
      contractNames.push(match[1]);
    }
    const sourceNames = [...info.mcp_tools.names].sort();
    const sortedContract = [...contractNames].sort();
    const sameNames =
      contractNames.length === EXPECTED_TOOL_COUNT &&
      sourceNames.length === sortedContract.length &&
      sourceNames.every((name, index) => name === sortedContract[index]);
    check(
      "mcp_tool_defs_contract",
      sameNames,
      sameNames
        ? `mcp.md §3 工具 schema 小节与 schema/defs.rs 一致（${contractNames.length} 个）`
        : `mcp.md §3 工具小节（${contractNames.length} 个）与 schema/defs.rs（${info.mcp_tools.names.length} 个）不一致`,
      { expected: sourceNames, actual: sortedContract },
    );
    const section22 = /^### 2\.2[\s\S]*?^### 2\.3/m.exec(mcpText)?.[0] ?? "";
    for (const [tier, expected] of Object.entries(EXPECTED_TIER_COUNTS)) {
      const match = new RegExp("`" + tier + "`\\s*会话看到\\s*(\\d+)\\s*个(?:工具)?").exec(section22);
      const actual = match ? Number(match[1]) : null;
      check(
        `mcp_tier_count_contract:${tier}`,
        actual === expected,
        actual !== null
          ? `mcp.md §2.2 ${tier} 可见工具数 = ${actual}${actual === expected ? "" : `，期望 ${expected}`}`
          : `mcp.md §2.2 找不到 ${tier} 可见工具数说明`,
        { expected, actual },
      );
    }
  }

  // ---- Tauri 版本对齐 ----
  if (tauriCargoText) {
    let requirement = null;
    const tableForm = /^tauri\s*=\s*\{([^}]*)\}/m.exec(tauriCargoText);
    if (tableForm) {
      requirement = /version\s*=\s*"([^"]+)"/.exec(tableForm[1])?.[1] ?? null;
    }
    if (!requirement) {
      requirement = /^tauri\s*=\s*"([^"]+)"/m.exec(tauriCargoText)?.[1] ?? null;
    }
    info.tauri.crate = requirement;
    check(
      "tauri_crate_requirement",
      Boolean(requirement),
      requirement
        ? `src-tauri/Cargo.toml tauri = ${requirement}`
        : "无法解析 src-tauri/Cargo.toml 的 tauri 依赖版本",
      { actual: requirement },
    );
  }
  const apiVersion = packageJson?.dependencies?.["@tauri-apps/api"] ?? null;
  const cliVersion = packageJson?.devDependencies?.["@tauri-apps/cli"] ?? null;
  info.tauri.api = apiVersion;
  info.tauri.cli = cliVersion;
  check(
    "tauri_js_api_version",
    Boolean(apiVersion),
    apiVersion ? `@tauri-apps/api = ${apiVersion}` : "package.json 缺少 @tauri-apps/api 依赖",
    { actual: apiVersion },
  );
  check(
    "tauri_js_cli_version",
    Boolean(cliVersion),
    cliVersion ? `@tauri-apps/cli = ${cliVersion}` : "package.json 缺少 @tauri-apps/cli 开发依赖",
    { actual: cliVersion },
  );

  const crateMinor = parseMajorMinor(info.tauri.crate);
  const apiMinor = parseMajorMinor(apiVersion);
  const cliMinor = parseMajorMinor(cliVersion);
  const allTauriMinor = [crateMinor, apiMinor, cliMinor];
  check(
    "tauri_major_minor_alignment",
    allTauriMinor.every((value) => value && value === crateMinor),
    allTauriMinor.every((value) => value && value === crateMinor)
      ? `Tauri major/minor 对齐: crate=${crateMinor}, api=${apiMinor}, cli=${cliMinor}`
      : `Tauri major/minor 不一致: crate=${crateMinor ?? "?"}, api=${apiMinor ?? "?"}, cli=${cliMinor ?? "?"}`,
    { crate: crateMinor, api: apiMinor, cli: cliMinor },
  );
  info.tauri.major_minor = crateMinor;

  const cargoLockText = readText(root, "Cargo.lock", errors);
  if (cargoLockText) {
    const locked =
      /\[\[package\]\]\r?\nname = "tauri"\r?\nversion = "([^"]+)"/.exec(cargoLockText)?.[1] ?? null;
    info.tauri.cargo_lock = locked;
    check(
      "tauri_cargo_lock_alignment",
      Boolean(locked) && parseMajorMinor(locked) === crateMinor,
      locked
        ? `Cargo.lock tauri = ${locked}${parseMajorMinor(locked) === crateMinor ? "" : `，与 crate major/minor ${crateMinor ?? "?"} 不一致`}`
        : "Cargo.lock 找不到 tauri 包版本",
      { expected: crateMinor, actual: locked },
    );
  }
  const pnpmLockText = readText(root, "apps/desktop/pnpm-lock.yaml", errors);
  if (pnpmLockText) {
    for (const [label, pkg, version] of [
      ["api", "@tauri-apps/api", apiVersion],
      ["cli", "@tauri-apps/cli", cliVersion],
    ]) {
      const lockedEntry = version
        ? new RegExp(
            `${pkg.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}@${version.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}['"]?\\s*:`,
          )
        : null;
      const present = Boolean(lockedEntry) && lockedEntry.test(pnpmLockText);
      check(
        `tauri_pnpm_lock_alignment:${label}`,
        present,
        present
          ? `pnpm-lock.yaml 包含 ${pkg}@${version}`
          : `pnpm-lock.yaml 未找到 ${pkg}@${version} 的锁定条目`,
        { actual: version },
      );
    }
  }

  return {
    ok: errors.length === 0,
    root,
    version: info.version,
    checks,
    errors,
    info,
  };
}

export function formatVersionText(state) {
  const lines = [`版本一致性检查（${state.root}）`];
  for (const check of state.checks) {
    lines.push(`${check.ok ? "[ok]" : "[FAIL]"} ${check.message}`);
  }
  if (state.ok) {
    lines.push(`结果: 通过（${state.checks.length} 项检查，应用版本 ${state.version ?? "未知"}）`);
  } else {
    lines.push(`结果: 失败（${state.errors.length} 项问题）`);
    for (const error of state.errors) {
      lines.push(`  - ${error}`);
    }
  }
  return lines.join("\n");
}

function printHelp() {
  console.log(
    [
      "用法: node scripts/check-versions.mjs [--json] [--root DIR]",
      "",
      "校验 Cargo workspace/成员、desktop package.json、tauri.conf.json、PKGBUILD、",
      "契约与文档文头版本、库 schema 版本、MCP 工具面与 Tauri 依赖 major/minor。",
      "不一致时退出码为 1。",
    ].join("\n"),
  );
}

function parseArgs(argv) {
  const options = { json: false, root: REPO_ROOT, help: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--json") {
      options.json = true;
    } else if (arg === "--root") {
      const value = argv[index + 1];
      if (!value) {
        throw new Error("--root 需要目录参数");
      }
      options.root = path.resolve(value);
      index += 1;
    } else if (arg === "--help" || arg === "-h") {
      options.help = true;
    } else {
      throw new Error(`未知参数: ${arg}`);
    }
  }
  return options;
}

function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`[versions] ${error.message}`);
    process.exitCode = 2;
    return;
  }
  if (options.help) {
    printHelp();
    return;
  }
  const state = collectVersionState(options.root);
  if (options.json) {
    console.log(JSON.stringify(state, null, 2));
  } else {
    console.log(formatVersionText(state));
  }
  process.exitCode = state.ok ? 0 : 1;
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(SCRIPT_PATH)) {
  main();
}
