#!/usr/bin/env node
// 在干净临时库 + 独立 Core 上运行发布冒烟：
// 导入合成 PNG → 首个搜索 → asset get → stdio MCP（13 个只读工具 + search_assets）
// → 回环 HTTP MCP（initialize/tools/list/search_assets + 错误 Host 403）→ core stop。
//
// 用法：
//   node scripts/release-smoke.mjs --bin-dir <解压或安装目录> [--platform linux|windows]
//        [--skip-http] [--output FILE] [--keep-temp] [--timeout-seconds N]
//
// 进度写 stderr，最终 JSON 摘要写 stdout（并可选写入 --output 文件）。

import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import zlib from "node:zlib";

import { fileURLToPath } from "node:url";

const SCRIPT_PATH = fileURLToPath(import.meta.url);
const READ_ONLY_TOOLS = [
  "cancel_job",
  "export_assets",
  "find_similar",
  "get_assets",
  "get_capabilities",
  "get_job",
  "get_previews",
  "get_rights",
  "inspect_content",
  "list_facets",
  "manage_candidates",
  "read_content",
  "search_assets",
];
const SEARCH_TOKEN = "smokeprobe";
const EXPECTED_TOOL_COUNT = 21;
const EXPECTED_TIER_COUNTS = { read_only: 13, metadata_write: 15, full_content_write: 21 };

const USAGE = `用法:
  node scripts/release-smoke.mjs --bin-dir <DIR> [选项]
      选项:
        --bin-dir DIR         包含 shiori-core / shiori / shiori-mcp / shiori-search / shiori-desktop 的目录
        --platform linux|windows  可执行文件后缀与平台（默认按当前系统）
        --skip-http           跳过回环 HTTP MCP 冒烟（仅阶段性调试；正式 CI 不应跳过）
        --output FILE         将 JSON 摘要同时写入文件
        --timeout-seconds N   搜索索引就绪/进程等待超时秒数（默认 90）
        --keep-temp           保留临时库与运行时目录用于排查
        --help`;

function log(message) {
  process.stderr.write(`[smoke] ${message}\n`);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function sha256Hex(data) {
  return crypto.createHash("sha256").update(data).digest("hex");
}

function truncate(text, limit = 1200) {
  if (!text) {
    return "";
  }
  const value = String(text);
  return value.length > limit ? `${value.slice(0, limit)}…` : value;
}

// ---- 合成 PNG（带 alpha 的向上爆发示意，无需任何外部素材） ----

const PNG_CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let index = 0; index < 256; index += 1) {
    let value = index;
    for (let bit = 0; bit < 8; bit += 1) {
      value = value & 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1;
    }
    table[index] = value >>> 0;
  }
  return table;
})();

function pngCrc32(data) {
  let value = 0xffffffff;
  for (const byte of data) {
    value = PNG_CRC_TABLE[(value ^ byte) & 0xff] ^ (value >>> 8);
  }
  return (value ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBytes = Buffer.from(type, "ascii");
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length, 0);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(pngCrc32(Buffer.concat([typeBytes, data])), 0);
  return Buffer.concat([length, typeBytes, data, crc]);
}

function makeSmokePng() {
  const width = 64;
  const height = 64;
  const pixels = Buffer.alloc(width * height * 4, 0);
  function setPixel(x, y, rgba) {
    if (x < 0 || y < 0 || x >= width || y >= height) {
      return;
    }
    const offset = (y * width + x) * 4;
    pixels[offset] = rgba[0];
    pixels[offset + 1] = rgba[1];
    pixels[offset + 2] = rgba[2];
    pixels[offset + 3] = rgba[3];
  }
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const dx = Math.abs(x - 31.5);
      const inHead = y >= 8 && y <= 34 && dx <= (y - 8) * 0.95;
      const inStem = y > 28 && y <= 58 && Math.abs(x - 31.5) <= 5;
      if (inHead || inStem) {
        const alpha = y < 14 ? 150 : y > 50 ? 210 : 245;
        setPixel(x, y, [236, 150, 62, alpha]);
      }
    }
  }
  // 少量半透明边缘像素，确保测试图包含真实 alpha 变化。
  for (let y = 20; y < 24; y += 1) {
    for (let x = 24; x < 40; x += 1) {
      if (pixels[(y * width + x) * 4 + 3] === 0) {
        setPixel(x, y, [255, 220, 180, 96]);
      }
    }
  }
  const raw = Buffer.alloc((width * 4 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    raw[y * (width * 4 + 1)] = 0;
    pixels.copy(raw, y * (width * 4 + 1) + 1, y * width * 4, (y + 1) * width * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  return Buffer.concat([
    signature,
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", zlib.deflateSync(raw, { level: 6 })),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

// ---- 子进程与 CLI ----

function binaryName(stem, platform) {
  return platform === "windows" ? `${stem}.exe` : stem;
}

function runCommand(command, args, options = {}) {
  const timeoutMs = options.timeoutMs ?? 30000;
  const result = spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env ?? process.env,
    encoding: "utf8",
    timeout: timeoutMs,
    maxBuffer: 16 * 1024 * 1024,
    windowsHide: true,
  });
  if (result.error) {
    if (result.error.code === "ETIMEDOUT") {
      return {
        status: null,
        stdout: result.stdout ?? "",
        stderr: `${result.stderr ?? ""}\n[timeout after ${timeoutMs}ms]`,
        timedOut: true,
      };
    }
    return {
      status: null,
      stdout: result.stdout ?? "",
      stderr: `${result.stderr ?? ""}\n${result.error.message}`,
      spawnError: result.error,
    };
  }
  return { status: result.status, stdout: result.stdout ?? "", stderr: result.stderr ?? "" };
}

function parseJsonOutput(label, result, options = {}) {
  if (result.status !== 0) {
    throw new Error(
      `${label} 失败（exit=${result.status ?? "signal"}）: ${truncate(result.stderr || (options.sensitive ? "(stdout 已隐去)" : result.stdout))}`,
    );
  }
  try {
    return JSON.parse(result.stdout);
  } catch (error) {
    throw new Error(
      `${label} 输出不是合法 JSON: ${error.message}; stdout=${options.sensitive ? "(已隐去)" : truncate(result.stdout)} stderr=${truncate(result.stderr)}`,
    );
  }
}

// ---- 归档清单/校验文件检查（若解压目录包含） ----

function verifyLocalSums(binDir) {
  const sumsPath = path.join(binDir, "SHA256SUMS");
  if (!fs.existsSync(sumsPath)) {
    return null;
  }
  const lines = fs.readFileSync(sumsPath, "utf8").split(/\r?\n/);
  let count = 0;
  const root = path.resolve(binDir);
  for (const line of lines) {
    if (!line.trim()) {
      continue;
    }
    const match = /^([0-9a-f]{64})  (.+)$/.exec(line);
    if (!match) {
      throw new Error(`SHA256SUMS 行格式非法: ${line}`);
    }
    const relativeName = match[2];
    if (relativeName.includes("..") || relativeName.startsWith("/") || relativeName.includes("\\")) {
      throw new Error(`SHA256SUMS 条目路径非法: ${relativeName}`);
    }
    const target = path.resolve(root, ...relativeName.split("/"));
    if (!target.startsWith(root + path.sep)) {
      throw new Error(`SHA256SUMS 条目路径越界: ${relativeName}`);
    }
    if (!fs.existsSync(target)) {
      throw new Error(`SHA256SUMS 列出的文件不存在: ${relativeName}`);
    }
    const actual = sha256Hex(fs.readFileSync(target));
    if (actual !== match[1]) {
      throw new Error(`SHA256SUMS 校验失败: ${relativeName}`);
    }
    count += 1;
  }
  return { files: count, ok: true };
}

function readReleaseManifest(binDir) {
  const manifestPath = path.join(binDir, "RELEASE.json");
  if (!fs.existsSync(manifestPath)) {
    return null;
  }
  let release;
  try {
    release = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  } catch (error) {
    throw new Error(`RELEASE.json 不是合法 JSON: ${error.message}`);
  }
  if (release.schema !== "shiori.release.v1") {
    throw new Error(`RELEASE.json schema 字段应为 shiori.release.v1，实际 ${release.schema}`);
  }
  if (release.tool_count !== EXPECTED_TOOL_COUNT) {
    throw new Error(`RELEASE.json tool_count=${release.tool_count}，期望 ${EXPECTED_TOOL_COUNT}`);
  }
  for (const [tier, expected] of Object.entries(EXPECTED_TIER_COUNTS)) {
    if (release.tier_tool_counts?.[tier] !== expected) {
      throw new Error(
        `RELEASE.json tier_tool_counts.${tier}=${release.tier_tool_counts?.[tier]}，期望 ${expected}`,
      );
    }
  }
  if (!Number.isInteger(release.library_schema_version)) {
    throw new Error("RELEASE.json 缺少 library_schema_version");
  }
  if (!release.contract_versions || typeof release.contract_versions !== "object") {
    throw new Error("RELEASE.json 缺少 contract_versions");
  }
  return release;
}

// ---- stdio MCP JSON-RPC 客户端 ----

class StdioRpcClient {
  constructor(child) {
    this.child = child;
    this.buffer = "";
    this.nextId = 1;
    this.pending = new Map();
    this.notifications = [];
    this.stderr = "";
    this.protocolError = null;
    this.exited = false;
    this.exitInfo = null;
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => this.onData(chunk));
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => {
      if (this.stderr.length < 16000) {
        this.stderr += chunk;
      }
    });
    child.on("error", (error) => {
      this.failAll(new Error(`shiori-mcp 启动失败: ${error.message}`));
    });
    child.on("exit", (code, signal) => {
      this.exited = true;
      this.exitInfo = { code, signal };
      this.failAll(
        new Error(`shiori-mcp 提前退出（code=${code}, signal=${signal}）: ${truncate(this.stderr)}`),
      );
    });
  }

  onData(chunk) {
    this.buffer += chunk;
    while (true) {
      const newline = this.buffer.indexOf("\n");
      if (newline < 0) {
        break;
      }
      const line = this.buffer.slice(0, newline).trim();
      this.buffer = this.buffer.slice(newline + 1);
      if (!line) {
        continue;
      }
      let message;
      try {
        message = JSON.parse(line);
      } catch (error) {
        this.protocolError = `stdout 出现非法 JSON: ${truncate(line)}`;
        continue;
      }
      if (message.id !== undefined && this.pending.has(message.id)) {
        const entry = this.pending.get(message.id);
        this.pending.delete(message.id);
        clearTimeout(entry.timer);
        entry.resolve(message);
      } else {
        this.notifications.push(message);
      }
    }
  }

  failAll(error) {
    for (const entry of this.pending.values()) {
      clearTimeout(entry.timer);
      entry.reject(error);
    }
    this.pending.clear();
  }

  request(method, params, timeoutMs = 20000) {
    const id = this.nextId;
    this.nextId += 1;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(
          new Error(
            `MCP 请求 ${method} 超时（${timeoutMs}ms）: stderr=${truncate(this.stderr)}`,
          ),
        );
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      const line = `${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`;
      this.child.stdin.write(line, (error) => {
        if (error) {
          this.pending.delete(id);
          clearTimeout(timer);
          reject(new Error(`写入 stdio MCP 失败: ${error.message}`));
        }
      });
    });
  }

  notify(method, params) {
    const line = `${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`;
    this.child.stdin.write(line);
  }

  async close(timeoutMs = 4000) {
    if (!this.exited) {
      try {
        this.child.stdin.end();
      } catch {
        // 忽略关闭错误，随后强制终止。
      }
      const deadline = Date.now() + timeoutMs;
      while (!this.exited && Date.now() < deadline) {
        await sleep(50);
      }
      if (!this.exited) {
        try {
          this.child.kill();
        } catch {
          // 进程可能已经退出。
        }
        const forceDeadline = Date.now() + 1000;
        while (!this.exited && Date.now() < forceDeadline) {
          await sleep(50);
        }
      }
    }
  }
}

function expectRpcResult(message, label) {
  if (message?.error) {
    throw new Error(`${label} 返回 JSON-RPC 错误: ${JSON.stringify(message.error)}`);
  }
  if (!message || message.result === undefined) {
    throw new Error(`${label} 缺少 JSON-RPC result`);
  }
  return message.result;
}

function toolSearchHit(toolResult, assetId) {
  if (toolResult?.isError) {
    throw new Error(`MCP search_assets 返回工具错误: ${JSON.stringify(toolResult.structuredContent)}`);
  }
  const items = toolResult?.structuredContent?.items;
  if (!Array.isArray(items)) {
    throw new Error(`MCP search_assets 缺少 structuredContent.items: ${truncate(JSON.stringify(toolResult))}`);
  }
  const match = items.find((item) => item && item.asset_id === assetId);
  if (!match) {
    throw new Error(
      `MCP search_assets 未命中 ${assetId}（items=${items.map((item) => item?.asset_id).join(",") || "空"}）`,
    );
  }
  return match;
}

// ---- HTTP MCP ----

function httpPost({ host, port, headers, body, timeoutMs = 20000 }) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host,
        port,
        path: "/mcp",
        method: "POST",
        headers,
      },
      (response) => {
        const chunks = [];
        response.on("data", (chunk) => chunks.push(chunk));
        response.on("end", () => {
          resolve({
            status: response.statusCode ?? 0,
            headers: response.headers,
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
      },
    );
    request.setTimeout(timeoutMs, () => {
      request.destroy(new Error(`HTTP 请求超时（${timeoutMs}ms）`));
    });
    request.on("error", reject);
    if (body !== undefined) {
      request.write(body);
    }
    request.end();
  });
}

function parseSseMessages(text) {
  const messages = [];
  for (const block of text.split(/\r?\n\r?\n/)) {
    const dataLines = [];
    for (const line of block.split(/\r?\n/)) {
      if (line.startsWith("data:")) {
        dataLines.push(line.slice(5).replace(/^ /, ""));
      }
    }
    if (dataLines.length > 0) {
      messages.push(JSON.parse(dataLines.join("\n")));
    }
  }
  return messages;
}

function parseHttpRpcResponse(response, label) {
  if (response.status !== 200) {
    throw new Error(
      `${label} HTTP 状态 ${response.status}（期望 200）: ${truncate(response.body)}`,
    );
  }
  const contentType = String(response.headers["content-type"] ?? "");
  if (contentType.includes("application/json")) {
    return JSON.parse(response.body);
  }
  if (contentType.includes("text/event-stream")) {
    const messages = parseSseMessages(response.body);
    const withId = messages.find((message) => message.id !== undefined);
    if (!withId) {
      throw new Error(`${label} SSE 响应中没有带 id 的 JSON-RPC 消息: ${truncate(response.body)}`);
    }
    return withId;
  }
  throw new Error(`${label} 响应 Content-Type 非法: ${contentType}`);
}

async function waitForReadyFile(readyPath, child, stderrState, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (fs.existsSync(readyPath)) {
      try {
        const ready = JSON.parse(fs.readFileSync(readyPath, "utf8"));
        if (Number.isInteger(ready.port) && ready.port > 0 && typeof ready.listen === "string") {
          return ready;
        }
      } catch {
        // ready-file 可能正在原子替换，稍后重试。
      }
    }
    if (child.exitCode !== null) {
      const hint = /unexpected argument `?http`?|unrecognized subcommand|invalid subcommand/i.test(
        stderrState.text,
      )
        ? "（该构建可能尚未包含回环 HTTP MCP；阶段性调试可用 --skip-http，但正式发布 CI 不得跳过）"
        : "";
      throw new Error(
        `shiori-mcp http 提前退出（code=${child.exitCode}）${hint}: ${truncate(stderrState.text)}`,
      );
    }
    await sleep(50);
  }
  throw new Error(
    `等待 shiori-mcp http ready-file 超时（${timeoutMs}ms）: ${truncate(stderrState.text)}`,
  );
}

// ---- 主流程 ----

function parseArgs(argv) {
  const options = {
    binDir: null,
    platform: process.platform === "win32" ? "windows" : "linux",
    skipHttp: false,
    output: null,
    keepTemp: false,
    timeoutSeconds: 90,
    help: false,
  };
  const valueOptions = new Set(["--bin-dir", "--platform", "--output", "--timeout-seconds"]);
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--help" || arg === "-h") {
      options.help = true;
    } else if (arg === "--skip-http") {
      options.skipHttp = true;
    } else if (arg === "--keep-temp") {
      options.keepTemp = true;
    } else if (valueOptions.has(arg)) {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new Error(`${arg} 需要参数值`);
      }
      index += 1;
      if (arg === "--bin-dir") options.binDir = value;
      else if (arg === "--platform") {
        if (value !== "linux" && value !== "windows") {
          throw new Error("--platform 必须是 linux 或 windows");
        }
        options.platform = value;
      } else if (arg === "--output") options.output = value;
      else if (arg === "--timeout-seconds") {
        const parsed = Number(value);
        if (!Number.isFinite(parsed) || parsed <= 0) {
          throw new Error("--timeout-seconds 必须是正数");
        }
        options.timeoutSeconds = parsed;
      }
    } else {
      throw new Error(`未知参数: ${arg}`);
    }
  }
  return options;
}

async function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`[smoke] ${error.message}\n\n${USAGE}`);
    process.exitCode = 2;
    return;
  }
  if (options.help) {
    console.log(USAGE);
    return;
  }
  if (!options.binDir) {
    console.error(`[smoke] 缺少 --bin-dir\n\n${USAGE}`);
    process.exitCode = 2;
    return;
  }

  const startedAt = new Date();
  const timeoutMs = options.timeoutSeconds * 1000;
  const binDir = path.resolve(options.binDir);
  const cliPath = path.join(binDir, binaryName("shiori", options.platform));
  const corePath = path.join(binDir, binaryName("shiori-core", options.platform));
  const mcpPath = path.join(binDir, binaryName("shiori-mcp", options.platform));
  const searchPath = path.join(binDir, binaryName("shiori-search", options.platform));
  const desktopPath = path.join(binDir, binaryName("shiori-desktop", options.platform));
  const summary = {
    schema: "shiori.release-smoke.v1",
    ok: false,
    platform: options.platform,
    bin_dir: binDir,
    version: null,
    versions: {},
    search_binary: null,
    commit: null,
    contract_versions: null,
    library_schema_version: null,
    tool_count_expected: EXPECTED_TOOL_COUNT,
    tier_tool_counts: EXPECTED_TIER_COUNTS,
    first_search: null,
    import: null,
    asset_get: null,
    stdio: null,
    http: { skipped: options.skipHttp },
    checksum_verification: null,
    release_manifest_verification: null,
    started_at: startedAt.toISOString(),
    finished_at: null,
    duration_ms: null,
    error: null,
  };

  let tempDir = null;
  let runtimeDir = null;
  let coreStarted = false;
  let corePid = null;
  let stdioClient = null;
  let httpChild = null;
  let httpStderr = { text: "" };
  let output = null;

  try {
    // 0. 必需可执行文件与解压目录内的校验文件
    for (const [label, filePath] of [
      ["shiori-core", corePath],
      ["shiori", cliPath],
      ["shiori-mcp", mcpPath],
      ["shiori-search", searchPath],
      ["shiori-desktop", desktopPath],
    ]) {
      if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) {
        throw new Error(`bin-dir 缺少可执行文件 ${label}: ${filePath}`);
      }
    }
    log(`检查工件目录 ${binDir}`);
    summary.checksum_verification = verifyLocalSums(binDir);
    if (summary.checksum_verification) {
      log(`SHA256SUMS 校验通过（${summary.checksum_verification.files} 个文件）`);
    }
    const release = readReleaseManifest(binDir);
    if (release) {
      summary.commit = release.commit ?? null;
      summary.contract_versions = release.contract_versions;
      const expectedTarget = options.platform === "windows" ? "windows-x64" : "linux-x64";
      if (release.target && release.target !== expectedTarget) {
        throw new Error(`RELEASE.json target=${release.target} 与 --platform ${options.platform} 不一致`);
      }
      summary.release_manifest_verification = {
        ok: true,
        target: release.target,
        version: release.version,
        tool_count: release.tool_count,
        tier_tool_counts: release.tier_tool_counts,
        library_schema_version: release.library_schema_version,
      };
      summary.version = release.version;
    }

    // 1. 二进制版本
    const cliVersionResult = runCommand(cliPath, ["--version"], { timeoutMs: 15000 });
    if (cliVersionResult.status !== 0) {
      const versionText = cliVersionResult.spawnError
        ? cliVersionResult.stderr
        : cliVersionResult.status === null
          ? cliVersionResult.stderr
          : "";
      if (versionText && /Exec format error|ENOEXEC|Permission denied/i.test(versionText)) {
        throw new Error(`无法执行 ${cliPath}: ${truncate(cliVersionResult.stderr)}`);
      }
    }
    const cliVersion = /(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)/.exec(cliVersionResult.stdout)?.[1] ?? null;
    if (cliVersionResult.status !== 0 || !cliVersion) {
      throw new Error(
        `shiori --version 失败（exit=${cliVersionResult.status}）: ${truncate(cliVersionResult.stderr || cliVersionResult.stdout)}`,
      );
    }
    const coreVersionResult = runCommand(corePath, ["--version"], { timeoutMs: 15000 });
    const coreVersion = /(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)/.exec(coreVersionResult.stdout)?.[1] ?? null;
    if (coreVersionResult.status !== 0 || !coreVersion) {
      throw new Error(
        `shiori-core --version 失败（exit=${coreVersionResult.status}）: ${truncate(coreVersionResult.stderr || coreVersionResult.stdout)}`,
      );
    }
    if (cliVersion !== coreVersion) {
      throw new Error(`CLI 版本 ${cliVersion} 与 Core 版本 ${coreVersion} 不一致`);
    }
    summary.version = summary.version ?? cliVersion;
    if (summary.version !== cliVersion) {
      throw new Error(`RELEASE.json 版本 ${summary.version} 与二进制版本 ${cliVersion} 不一致`);
    }
    const searchVersionResult = runCommand(searchPath, ["--version"], { timeoutMs: 15000 });
    const searchVersion = /(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)/.exec(searchVersionResult.stdout)?.[1] ?? null;
    if (searchVersionResult.status !== 0 || !searchVersion) {
      throw new Error(
        `shiori-search --version 失败（exit=${searchVersionResult.status}）: ${truncate(searchVersionResult.stderr || searchVersionResult.stdout)}`,
      );
    }
    if (searchVersion !== cliVersion) {
      throw new Error(`shiori-search 版本 ${searchVersion} 与 CLI ${cliVersion} 不一致`);
    }
    const searchHelpResult = runCommand(searchPath, ["--help"], { timeoutMs: 15000 });
    const searchHelp = searchHelpResult.stdout || "";
    if (
      searchHelpResult.status !== 0 ||
      !searchHelp.includes("--snapshot") ||
      !searchHelp.includes("--listen") ||
      !searchHelp.includes("--shutdown-on-stdin-eof")
    ) {
      throw new Error(
        `shiori-search --help 失败或缺少必需参数: ${truncate(searchHelpResult.stderr || searchHelp)}`,
      );
    }
    summary.search_binary = { version: searchVersion, help_ok: true };
    summary.versions = { cli: cliVersion, core: coreVersion, search: searchVersion };
    log(`版本 ${cliVersion}（CLI/Core/Search 一致）`);

    // 2. 临时库、合成样本与清单
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "shiori-release-smoke-"));
    const libraryDir = path.join(tempDir, "library");
    runtimeDir = path.join(tempDir, "runtime");
    const importRootDir = path.join(tempDir, "import-root");
    fs.mkdirSync(importRootDir, { recursive: true });
    fs.writeFileSync(path.join(importRootDir, "smoke.png"), makeSmokePng());
    const manifestPath = path.join(tempDir, "manifest.json");
    fs.writeFileSync(
      manifestPath,
      `${JSON.stringify(
        {
          items: [
            {
              source: "smoke.png",
              metadata: {
                title: "Shiori Smoke Probe",
                summary: "Release smoke fixture",
                description:
                  "smokeprobe synthetic release smoke fixture with upward orange burst.",
                tags: ["smokeprobe", "release-smoke"],
              },
              frame_structure: { mode: "single" },
            },
          ],
        },
        null,
        2,
      )}\n`,
      "utf8",
    );
    log(`临时目录 ${tempDir}`);

    const env = { ...process.env, SHIORI_CORE_BIN: corePath };
    const runCli = (args, commandTimeoutMs = 30000) =>
      runCommand(cliPath, ["--runtime-dir", runtimeDir, "--json", ...args], {
        timeoutMs: commandTimeoutMs,
        env,
      });
    const runCliJson = (args, label, commandTimeoutMs = 30000) =>
      parseJsonOutput(label, runCli(args, commandTimeoutMs));

    // 3. 启动独立 Core
    const started = runCliJson(
      ["core", "start", "--library", libraryDir],
      "shiori core start",
      20000,
    );
    coreStarted = true;
    corePid = Number.isInteger(started.pid) ? started.pid : null;
    const server = started.server ?? started;
    summary.library_schema_version = server.library_schema_version ?? null;
    if (started.started !== true) {
      throw new Error(`core start 未返回 started=true: ${truncate(JSON.stringify(started))}`);
    }
    if (summary.library_schema_version === null) {
      throw new Error("core start 输出缺少 library_schema_version");
    }
    if (release && release.library_schema_version !== summary.library_schema_version) {
      throw new Error(
        `RELEASE.json library_schema_version=${release.library_schema_version} 与 Core 实际 ${summary.library_schema_version} 不一致`,
      );
    }
    const statusStarted = runCliJson(["core", "status"], "shiori core status", 15000);
    const statusServer = statusStarted.server ?? statusStarted;
    if (statusServer.library_schema_version !== summary.library_schema_version) {
      throw new Error("core status 与 core start 返回的 library_schema_version 不一致");
    }
    summary.versions.server = statusServer.server_version ?? null;
    log(`Core 已启动（schema ${summary.library_schema_version}）`);

    // 4. 授权导入根、预演并提交合成 PNG
    const rootAdded = runCliJson(
      ["import-root", "add", importRootDir, "--label", "release-smoke"],
      "shiori import-root add",
      15000,
    );
    const rootId = rootAdded.root?.root_id ?? rootAdded.root_id;
    if (!rootId) {
      throw new Error(`import-root add 缺少 root_id: ${truncate(JSON.stringify(rootAdded))}`);
    }
    const plan = runCliJson(
      ["import", "plan", "--root-id", rootId, "--manifest", manifestPath],
      "shiori import plan",
      30000,
    );
    if (plan.status !== "succeeded" || !plan.draft_id) {
      throw new Error(`import plan 未成功: ${truncate(JSON.stringify(plan))}`);
    }
    const commit = runCliJson(
      ["import", "commit", "--draft-id", plan.draft_id, "--wait"],
      "shiori import commit --wait",
      Math.max(60000, timeoutMs),
    );
    if (commit.status !== "succeeded") {
      throw new Error(`import commit 未成功（status=${commit.status}）: ${truncate(JSON.stringify(commit))}`);
    }
    const commitItem = commit.result?.import_commit?.items?.find((item) => item.ok && item.asset_id);
    if (!commitItem) {
      throw new Error(`import commit 结果缺少成功项: ${truncate(JSON.stringify(commit))}`);
    }
    const assetId = commitItem.asset_id;
    const versionId = commitItem.version_id ?? null;
    summary.import = {
      job_id: commit.job_id,
      asset_id: assetId,
      version_id: versionId,
      success_count: commit.result?.import_commit?.success_count ?? null,
      failure_count: commit.result?.import_commit?.failure_count ?? null,
    };
    log(`导入完成 asset_id=${assetId}`);

    // 5. 首个搜索任务（轮询词法索引就绪）
    const searchStarted = Date.now();
    let searchAttempts = 0;
    let searchResult = null;
    let searchHit = null;
    while (Date.now() - searchStarted < timeoutMs) {
      searchAttempts += 1;
      searchResult = runCliJson(
        ["search", SEARCH_TOKEN, "--limit", "5"],
        "shiori search",
        30000,
      );
      searchHit = searchResult.items?.find((item) => item.asset_id === assetId) ?? null;
      if (searchHit) {
        break;
      }
      await sleep(120);
    }
    if (!searchHit) {
      throw new Error(
        `搜索 ${SEARCH_TOKEN} 在 ${options.timeoutSeconds}s 内未命中 ${assetId}（attempts=${searchAttempts}, items=${searchResult?.items?.length ?? 0}）`,
      );
    }
    const rank = searchResult.items.findIndex((item) => item.asset_id === assetId) + 1;
    summary.first_search = {
      query: SEARCH_TOKEN,
      attempts: searchAttempts,
      elapsed_ms: Date.now() - searchStarted,
      item_count: searchResult.items.length,
      asset_id: assetId,
      version_id: searchHit.version_id ?? null,
      rank,
      modes_used: searchResult.retrieval?.modes_used ?? [],
      index_generation: searchResult.index_generation ?? null,
      coverage: searchResult.retrieval?.coverage ?? null,
    };
    log(
      `搜索命中 ${assetId}（第 ${rank} 名，${searchAttempts} 次尝试）`,
    );

    // 6. asset get
    const assetGet = runCliJson(
      ["asset", "get", "--asset-id", assetId],
      "shiori asset get",
      15000,
    );
    const assetItem = assetGet.items?.find((item) => item.ok && item.asset);
    if (!assetItem) {
      throw new Error(`asset get 未返回资产: ${truncate(JSON.stringify(assetGet))}`);
    }
    if (assetItem.asset.asset_id !== assetId) {
      throw new Error("asset get 返回的 asset_id 不一致");
    }
    if (versionId && assetItem.asset.current_version_id !== versionId) {
      throw new Error("asset get 的 current_version_id 与导入版本不一致");
    }
    summary.asset_get = {
      asset_id: assetItem.asset.asset_id,
      version_id: assetItem.asset.current_version_id,
      asset_class: assetItem.asset.asset_class ?? null,
      lifecycle: assetItem.asset.lifecycle?.status ?? null,
      title: assetItem.asset.metadata?.fields?.title ?? assetItem.asset.metadata?.title ?? null,
    };
    log("asset get 校验通过");

    // 7. 自动只读会话：不手动签发 token，适配器按身份自助打开并缓存
    const mcpStateDir = path.join(tempDir, "mcp-state");
    const mcpEnv = {
      ...process.env,
      SHIORI_RUNTIME_DIR: runtimeDir,
      SHIORI_STATE_DIR: mcpStateDir,
      SHIORI_PRINCIPAL_ID: "release-smoke-ai",
      SHIORI_ADAPTER: "mcp",
      SHIORI_CLIENT_NAME: "shiori-release-smoke",
    };
    delete mcpEnv.SHIORI_SESSION_TOKEN;
    delete mcpEnv.SHIORI_PRINCIPAL_KIND;
    delete mcpEnv.SHIORI_PRINCIPAL_DISPLAY_NAME;

    // 8. stdio MCP
    const stdioChild = spawn(mcpPath, [], {
      env: mcpEnv,
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    stdioClient = new StdioRpcClient(stdioChild);
    const initStdio = await stdioClient.request(
      "initialize",
      {
        protocolVersion: "2025-06-18",
        capabilities: { tools: { listChanged: true } },
        clientInfo: { name: "shiori-release-smoke", version: cliVersion },
      },
      20000,
    );
    const initStdioResult = expectRpcResult(initStdio, "stdio initialize");
    if (initStdioResult.serverInfo?.name !== "shiori-mcp") {
      throw new Error(`stdio initialize serverInfo.name 非预期: ${JSON.stringify(initStdioResult.serverInfo)}`);
    }
    const mcpVersion = initStdioResult.serverInfo?.version ?? null;
    if (mcpVersion && mcpVersion !== cliVersion) {
      throw new Error(`shiori-mcp 版本 ${mcpVersion} 与 CLI ${cliVersion} 不一致`);
    }
    summary.versions.mcp = mcpVersion;
    stdioClient.notify("notifications/initialized", {});
    const sessionList = runCliJson(["session", "list"], "shiori session list", 15000);
    const autoSession = (sessionList.sessions ?? []).find(
      (item) => item.principal?.id === "release-smoke-ai" && item.adapter === "mcp",
    );
    if (!autoSession) {
      throw new Error("自动只读会话未出现在 session list 中");
    }
    if (autoSession.tier !== "read_only" || autoSession.never_expires !== true) {
      throw new Error(
        `自动会话应为 read_only + never_expires，实际 tier=${autoSession.tier} never_expires=${autoSession.never_expires}`,
      );
    }
    const sessionId = autoSession.session_id ?? null;
    const toolsStdio = expectRpcResult(
      await stdioClient.request("tools/list", {}, 20000),
      "stdio tools/list",
    );
    const stdioNames = (toolsStdio.tools ?? []).map((tool) => tool.name).sort();
    if (
      stdioNames.length !== READ_ONLY_TOOLS.length ||
      stdioNames.some((name, index) => name !== READ_ONLY_TOOLS[index])
    ) {
      throw new Error(
        `read_only stdio tools/list 应为 ${READ_ONLY_TOOLS.length} 个只读工具，实际: ${stdioNames.join(",") || "空"}`,
      );
    }
    const stdioSearch = expectRpcResult(
      await stdioClient.request(
        "tools/call",
        { name: "search_assets", arguments: { query: SEARCH_TOKEN, limit: 5 } },
        20000,
      ),
      "stdio tools/call search_assets",
    );
    const stdioHit = toolSearchHit(stdioSearch, assetId);
    summary.stdio = {
      session_id: sessionId,
      tool_count: stdioNames.length,
      tool_names: stdioNames,
      search_hit_asset_id: stdioHit.asset_id,
      search_hit_version_id: stdioHit.version_id ?? null,
    };
    log("stdio MCP 冒烟通过（只读工具 + search_assets 命中）");
    await stdioClient.close();
    stdioClient = null;
    if (stdioChild.exitCode === null && !stdioChild.killed) {
      stdioChild.kill();
    }

    // 9. 回环 HTTP MCP
    if (!options.skipHttp) {
      const readyPath = path.join(tempDir, "mcp-ready.json");
      httpStderr = { text: "" };
      httpChild = spawn(
        mcpPath,
        [
          "http",
          "--runtime-dir",
          runtimeDir,
          "--listen",
          "127.0.0.1:0",
          "--ready-file",
          readyPath,
        ],
        { env: mcpEnv, stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
      );
      httpChild.stderr.setEncoding("utf8");
      httpChild.stderr.on("data", (chunk) => {
        if (httpStderr.text.length < 16000) {
          httpStderr.text += chunk;
        }
      });
      httpChild.on("error", (error) => {
        httpStderr.text += `\nspawn error: ${error.message}`;
      });
      const ready = await waitForReadyFile(readyPath, httpChild, httpStderr, Math.min(timeoutMs, 15000));
      if (ready.transport !== "http") {
        throw new Error(`ready-file transport=${ready.transport}，期望 http`);
      }
      const httpToken = ready.token;
      if (typeof httpToken !== "string" || !httpToken.startsWith("shiori_")) {
        throw new Error("自动会话 HTTP ready-file 缺少会话 token");
      }
      if (httpStderr.text.includes(httpToken)) {
        throw new Error("HTTP 自动会话 token 泄漏到 stderr");
      }
      const host = ready.host ?? "127.0.0.1";
      const port = ready.port;
      const baseHeaders = {
        Host: ready.listen ?? `${host}:${port}`,
        Authorization: `Bearer ${httpToken}`,
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
      };
      // 错误 Host 必须 403 host_not_allowed。
      const wrongHost = await httpPost({
        host,
        port,
        headers: { ...baseHeaders, Host: "evil.example" },
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: 99,
          method: "initialize",
          params: {
            protocolVersion: "2025-06-18",
            capabilities: {},
            clientInfo: { name: "host-check", version: "1" },
          },
        }),
      });
      if (wrongHost.status !== 403) {
        throw new Error(`HTTP MCP 错误 Host 应返回 403，实际 ${wrongHost.status}: ${truncate(wrongHost.body)}`);
      }
      let wrongHostBody;
      try {
        wrongHostBody = JSON.parse(wrongHost.body);
      } catch {
        throw new Error(`HTTP MCP 403 响应不是 JSON: ${truncate(wrongHost.body)}`);
      }
      if (wrongHostBody?.error?.details?.reason !== "host_not_allowed") {
        throw new Error(`HTTP MCP 403 响应缺少 host_not_allowed: ${truncate(wrongHost.body)}`);
      }

      const initHttp = parseHttpRpcResponse(
        await httpPost({
          host,
          port,
          headers: baseHeaders,
          body: JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            method: "initialize",
            params: {
              protocolVersion: "2025-06-18",
              capabilities: { tools: { listChanged: true } },
              clientInfo: { name: "shiori-release-smoke-http", version: cliVersion },
            },
          }),
        }),
        "HTTP initialize",
      );
      const initHttpResult = expectRpcResult(initHttp, "HTTP initialize");
      if (initHttpResult.serverInfo?.name !== "shiori-mcp") {
        throw new Error("HTTP initialize serverInfo.name 非预期");
      }
      const initializedNotification = await httpPost({
        host,
        port,
        headers: baseHeaders,
        body: JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized", params: {} }),
      });
      if (initializedNotification.status !== 202) {
        throw new Error(
          `HTTP notifications/initialized 应返回 202，实际 ${initializedNotification.status}: ${truncate(initializedNotification.body)}`,
        );
      }
      const toolsHttp = parseHttpRpcResponse(
        await httpPost({
          host,
          port,
          headers: baseHeaders,
          body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} }),
        }),
        "HTTP tools/list",
      );
      const httpResult = expectRpcResult(toolsHttp, "HTTP tools/list");
      const httpNames = (httpResult.tools ?? []).map((tool) => tool.name).sort();
      if (
        httpNames.length !== READ_ONLY_TOOLS.length ||
        httpNames.some((name, index) => name !== READ_ONLY_TOOLS[index])
      ) {
        throw new Error(
          `read_only HTTP tools/list 应为 ${READ_ONLY_TOOLS.length} 个只读工具，实际: ${httpNames.join(",") || "空"}`,
        );
      }
      const searchHttp = parseHttpRpcResponse(
        await httpPost({
          host,
          port,
          headers: baseHeaders,
          body: JSON.stringify({
            jsonrpc: "2.0",
            id: 3,
            method: "tools/call",
            params: { name: "search_assets", arguments: { query: SEARCH_TOKEN, limit: 5 } },
          }),
        }),
        "HTTP tools/call search_assets",
      );
      const httpSearchResult = expectRpcResult(searchHttp, "HTTP tools/call search_assets");
      const httpHit = toolSearchHit(httpSearchResult, assetId);
      summary.http = {
        skipped: false,
        listen: ready.listen,
        port,
        tool_count: httpNames.length,
        tool_names: httpNames,
        search_hit_asset_id: httpHit.asset_id,
        search_hit_version_id: httpHit.version_id ?? null,
        wrong_host_status: wrongHost.status,
        wrong_host_reason: wrongHostBody.error.details.reason,
      };
      log("HTTP MCP 冒烟通过（Host 403 + initialize/tools/list/search_assets）");

      if (httpChild.exitCode === null) {
        httpChild.kill();
        const deadline = Date.now() + 3000;
        while (httpChild.exitCode === null && Date.now() < deadline) {
          await sleep(50);
        }
        if (httpChild.exitCode === null) {
          try {
            httpChild.kill("SIGKILL");
          } catch {
            // 忽略。
          }
        }
      }
      httpChild = null;
    } else {
      log("已按 --skip-http 跳过 HTTP MCP 冒烟（最终发布前需去掉该参数复验）");
      summary.http = { skipped: true, reason: "skip-http flag" };
    }

    summary.ok = true;
  } catch (error) {
    summary.ok = false;
    summary.error = error?.message ?? String(error);
    log(`失败: ${summary.error}`);
  } finally {
    if (stdioClient) {
      try {
        await stdioClient.close(2000);
      } catch {
        // 清理阶段忽略。
      }
      if (stdioClient.child?.exitCode === null) {
        try {
          stdioClient.child.kill();
        } catch {
          // 忽略。
        }
      }
    }
    if (httpChild && httpChild.exitCode === null) {
      try {
        httpChild.kill();
      } catch {
        // 忽略。
      }
    }
    if (coreStarted && runtimeDir) {
      try {
        const stopped = runCommand(
          cliPath,
          ["--runtime-dir", runtimeDir, "--json", "core", "stop"],
          { timeoutMs: 15000, env: { ...process.env, SHIORI_CORE_BIN: corePath } },
        );
        if (stopped.status !== 0 && corePid) {
          try {
            process.kill(corePid);
          } catch {
            // 可能已经退出。
          }
        }
      } catch {
        if (corePid) {
          try {
            process.kill(corePid);
          } catch {
            // 忽略。
          }
        }
      }
    }
    if (tempDir && !options.keepTemp) {
      for (let attempt = 0; attempt < 8; attempt += 1) {
        try {
          fs.rmSync(tempDir, { recursive: true, force: true });
          break;
        } catch {
          await sleep(150);
        }
      }
    } else if (tempDir) {
      log(`保留临时目录: ${tempDir}`);
    }
    const finishedAt = new Date();
    summary.finished_at = finishedAt.toISOString();
    summary.duration_ms = finishedAt.getTime() - startedAt.getTime();
    const json = `${JSON.stringify(summary, null, 2)}\n`;
    if (options.output) {
      try {
        const target = path.resolve(options.output);
        fs.mkdirSync(path.dirname(target), { recursive: true });
        fs.writeFileSync(target, json, "utf8");
      } catch (error) {
        log(`写入 --output 失败: ${error.message}`);
        summary.ok = false;
      }
    }
    output = json;
  }
  if (output) {
    process.stdout.write(output);
  }
  process.exitCode = summary.ok ? 0 : 1;
}

main().catch((error) => {
  console.error(`[smoke] 未捕获错误: ${error?.stack ?? error}`);
  process.exitCode = 1;
});
