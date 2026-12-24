#!/usr/bin/env node
// 打包 Shiori 发布工件（Linux tar.gz / Windows zip），并支持校验与解压。
//
// 用法：
//   node scripts/package-release.mjs --target linux-x64 [--bin-dir target/release] [--out-dir target/release/bundle/release]
//   node scripts/package-release.mjs --target windows-x64 --bin-dir target/release --out-dir dist
//   node scripts/package-release.mjs --verify <ARCHIVE_OR_DIR> [--extract-dir DIR] [--json]
//
// 归档内包含四个可执行文件、INSTALL.md、RELEASE.json、SHA256SUMS（Linux 还包含
// shiori.desktop 与 hicolor 图标）。不依赖外部 tar/zip 工具，Node 24 内置 zlib 实现。

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

import { collectVersionState, REPO_ROOT } from "./check-versions.mjs";

const RELEASE_SCHEMA = "shiori.release.v1";
const TARGETS = ["linux-x64", "windows-x64"];
const EXPECTED_TOOL_COUNT = 21;
const EXPECTED_TIER_COUNTS = {
  read_only: 13,
  metadata_write: 15,
  full_content_write: 21,
};
const REQUIRED_CONTRACT_KEYS = ["core_api", "mcp", "design", "implementation"];

const USAGE = `用法:
  node scripts/package-release.mjs --target <linux-x64|windows-x64> [选项]
      选项:
        --bin-dir DIR       可执行文件目录（默认 target/release）
        --out-dir DIR       输出目录（默认 target/release/bundle/release）
        --version VER       期望应用版本（默认从仓库读取并校验一致性）
        --commit SHA        源码提交（默认 git rev-parse HEAD，失败为 unknown）
        --generated-at ISO  生成时间（默认当前 UTC 时间）
        --json              输出 JSON 摘要

  node scripts/package-release.mjs --verify <ARCHIVE_OR_DIR> [--extract-dir DIR] [--json]
      校验归档内 SHA256SUMS、RELEASE.json、清单哈希与 sidecar .sha256；
      --extract-dir 将归档解压到空目录（保留可执行位）。`;

class UsageError extends Error {}

function sha256Hex(data) {
  return crypto.createHash("sha256").update(data).digest("hex");
}

function sortValue(value) {
  if (Array.isArray(value)) {
    return value.map(sortValue);
  }
  if (value && typeof value === "object") {
    const sorted = {};
    for (const key of Object.keys(value).sort()) {
      sorted[key] = sortValue(value[key]);
    }
    return sorted;
  }
  return value;
}

function stableStringify(value) {
  return `${JSON.stringify(sortValue(value), null, 2)}\n`;
}

// ---- 路径与条目校验 ----

function validateRelativeName(name) {
  if (typeof name !== "string" || name.length === 0) {
    throw new Error("归档条目名为空");
  }
  if (name.includes("\0")) {
    throw new Error(`归档条目名包含 NUL: ${name}`);
  }
  if (name.startsWith("/") || /^[A-Za-z]:/.test(name) || name.includes("\\")) {
    throw new Error(`归档条目名必须是相对 POSIX 路径: ${name}`);
  }
  const segments = name.split("/");
  for (const segment of segments) {
    if (segment === "" || segment === "." || segment === "..") {
      throw new Error(`归档条目名包含非法路径段: ${name}`);
    }
  }
  return name;
}

function addEntry(entries, name, data, mode) {
  validateRelativeName(name);
  if (entries.has(name)) {
    throw new Error(`归档条目重复: ${name}`);
  }
  entries.set(name, { data: Buffer.from(data), mode });
}

// ---- tar.gz ----

function writeOctal(buffer, offset, length, value) {
  const text = Math.max(0, Math.floor(value)).toString(8);
  if (text.length > length - 1) {
    throw new Error(`数值 ${value} 超出 tar 字段长度`);
  }
  buffer.write(text.padStart(length - 1, "0") + "\0", offset, length, "ascii");
}

function tarHeader(name, size, mode, mtimeSeconds) {
  const nameBytes = Buffer.from(name, "utf8");
  if (nameBytes.length > 100) {
    throw new Error(`tar 条目名过长（>100 字节）: ${name}`);
  }
  const header = Buffer.alloc(512, 0);
  nameBytes.copy(header, 0);
  writeOctal(header, 100, 8, mode & 0o7777);
  writeOctal(header, 108, 8, 0);
  writeOctal(header, 116, 8, 0);
  writeOctal(header, 124, 12, size);
  writeOctal(header, 136, 12, mtimeSeconds);
  header.fill(0x20, 148, 156);
  header[156] = "0".charCodeAt(0);
  Buffer.from("ustar\0", "binary").copy(header, 257);
  Buffer.from("00", "binary").copy(header, 263);
  let checksum = 0;
  for (const byte of header) {
    checksum += byte;
  }
  const checksumText = checksum.toString(8).padStart(6, "0");
  header.write(`${checksumText}\0 `, 148, 8, "ascii");
  return header;
}

function writeTarGz(entries, mtimeSeconds) {
  const chunks = [];
  for (const [name, entry] of entries) {
    chunks.push(tarHeader(name, entry.data.length, entry.mode, mtimeSeconds));
    chunks.push(entry.data);
    const padding = (512 - (entry.data.length % 512)) % 512;
    if (padding > 0) {
      chunks.push(Buffer.alloc(padding, 0));
    }
  }
  chunks.push(Buffer.alloc(1024, 0));
  return zlib.gzipSync(Buffer.concat(chunks), { level: 9 });
}

function parseTarOctal(buffer, offset, length) {
  const text = buffer
    .subarray(offset, offset + length)
    .toString("ascii")
    .replace(/\0/g, " ")
    .trim();
  if (text === "") {
    return 0;
  }
  if (!/^[0-7]+$/.test(text)) {
    throw new Error(`tar 头字段不是合法八进制: ${JSON.stringify(text)}`);
  }
  return Number.parseInt(text, 8);
}

function readTarGz(buffer) {
  const tar = zlib.gunzipSync(buffer);
  const entries = new Map();
  let offset = 0;
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) {
      break;
    }
    const stored = parseTarOctal(header, 148, 8);
    let sum = 0;
    for (let index = 0; index < 512; index += 1) {
      sum += index >= 148 && index < 156 ? 0x20 : header[index];
    }
    if (sum !== stored) {
      throw new Error(`tar 头校验和错误（offset ${offset}）`);
    }
    const rawName = header
      .subarray(0, 100)
      .toString("utf8")
      .replace(/\0.*$/s, "");
    const prefix = header
      .subarray(345, 500)
      .toString("utf8")
      .replace(/\0.*$/s, "");
    const name = validateRelativeName(prefix ? `${prefix}/${rawName}` : rawName);
    const size = parseTarOctal(header, 124, 12);
    const mode = parseTarOctal(header, 100, 8);
    const typeFlag = String.fromCharCode(header[156] || 0x30);
    offset += 512;
    if (offset + size > tar.length) {
      throw new Error(`tar 条目不完整: ${name}`);
    }
    if (typeFlag === "0" || typeFlag === "\0") {
      if (entries.has(name)) {
        throw new Error(`tar 条目重复: ${name}`);
      }
      entries.set(name, {
        data: Buffer.from(tar.subarray(offset, offset + size)),
        mode,
      });
    } else if (typeFlag !== "5") {
      throw new Error(`不支持的 tar 条目类型 ${JSON.stringify(typeFlag)}: ${name}`);
    }
    offset += Math.ceil(size / 512) * 512;
  }
  return entries;
}

// ---- zip ----

const CRC32_TABLE = (() => {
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

function crc32(data) {
  let value = 0xffffffff;
  for (const byte of data) {
    value = CRC32_TABLE[(value ^ byte) & 0xff] ^ (value >>> 8);
  }
  return (value ^ 0xffffffff) >>> 0;
}

function dosDateTime(date) {
  const year = Math.max(1980, date.getUTCFullYear());
  const datePart = ((year - 1980) << 9) | ((date.getUTCMonth() + 1) << 5) | date.getUTCDate();
  const timePart =
    (date.getUTCHours() << 11) | (date.getUTCMinutes() << 5) | Math.floor(date.getUTCSeconds() / 2);
  return { datePart: datePart & 0xffff, timePart: timePart & 0xffff };
}

function writeZip(entries, timestampDate) {
  const { datePart, timePart } = dosDateTime(timestampDate);
  const localChunks = [];
  const centralChunks = [];
  let offset = 0;
  for (const [name, entry] of entries) {
    const nameBytes = Buffer.from(name, "utf8");
    if (nameBytes.length > 0xffff) {
      throw new Error(`zip 条目名过长: ${name}`);
    }
    const deflated = zlib.deflateRawSync(entry.data, { level: 9 });
    const useDeflate = deflated.length < entry.data.length;
    const method = useDeflate ? 8 : 0;
    const payload = useDeflate ? deflated : entry.data;
    if (entry.data.length > 0xffffffff || payload.length > 0xffffffff || offset > 0xffffffff) {
      throw new Error(`zip 条目超出 32 位限制（实现不支持 zip64）: ${name}`);
    }
    const checksum = crc32(entry.data);
    const flags = 0x0800;
    const local = Buffer.alloc(30, 0);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(flags, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt16LE(timePart, 10);
    local.writeUInt16LE(datePart, 12);
    local.writeUInt32LE(checksum, 14);
    local.writeUInt32LE(payload.length, 18);
    local.writeUInt32LE(entry.data.length, 22);
    local.writeUInt16LE(nameBytes.length, 26);
    local.writeUInt16LE(0, 28);
    const localOffset = offset;
    localChunks.push(local, nameBytes, payload);
    offset += local.length + nameBytes.length + payload.length;

    const central = Buffer.alloc(46, 0);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE((3 << 8) | 20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(flags, 8);
    central.writeUInt16LE(method, 10);
    central.writeUInt16LE(timePart, 12);
    central.writeUInt16LE(datePart, 14);
    central.writeUInt32LE(checksum, 16);
    central.writeUInt32LE(payload.length, 20);
    central.writeUInt32LE(entry.data.length, 24);
    central.writeUInt16LE(nameBytes.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(((0o100000 | (entry.mode & 0o7777)) << 16) >>> 0, 38);
    central.writeUInt32LE(localOffset, 42);
    centralChunks.push(central, nameBytes);
  }
  const centralBuffer = Buffer.concat(centralChunks);
  if (centralBuffer.length > 0xffffffff) {
    throw new Error("zip 中央目录超出 32 位限制");
  }
  const eocd = Buffer.alloc(22, 0);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.size, 8);
  eocd.writeUInt16LE(entries.size, 10);
  eocd.writeUInt32LE(centralBuffer.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...localChunks, centralBuffer, eocd]);
}

function readZip(buffer) {
  let eocd = -1;
  const min = Math.max(0, buffer.length - 22 - 65535);
  for (let index = buffer.length - 22; index >= min; index -= 1) {
    if (buffer.readUInt32LE(index) === 0x06054b50) {
      const commentLength = buffer.readUInt16LE(index + 20);
      if (index + 22 + commentLength === buffer.length) {
        eocd = index;
        break;
      }
    }
  }
  if (eocd < 0) {
    throw new Error("zip 找不到 EOCD 结束记录");
  }
  const entriesDisk = buffer.readUInt16LE(eocd + 8);
  const entriesTotal = buffer.readUInt16LE(eocd + 10);
  const centralSize = buffer.readUInt32LE(eocd + 12);
  const centralOffset = buffer.readUInt32LE(eocd + 16);
  if (entriesDisk !== entriesTotal) {
    throw new Error("不支持分卷 zip");
  }
  if (entriesTotal === 0xffff || centralOffset === 0xffffffff || centralSize === 0xffffffff) {
    throw new Error("不支持 zip64 归档");
  }
  if (centralOffset + centralSize > buffer.length) {
    throw new Error("zip 中央目录越界");
  }
  const entries = new Map();
  let offset = centralOffset;
  for (let index = 0; index < entriesTotal; index += 1) {
    if (offset + 46 > buffer.length || buffer.readUInt32LE(offset) !== 0x02014b50) {
      throw new Error(`zip 中央目录条目损坏（index ${index}）`);
    }
    const flags = buffer.readUInt16LE(offset + 8);
    const method = buffer.readUInt16LE(offset + 10);
    const checksum = buffer.readUInt32LE(offset + 16);
    const compressedSize = buffer.readUInt32LE(offset + 20);
    const uncompressedSize = buffer.readUInt32LE(offset + 24);
    const nameLength = buffer.readUInt16LE(offset + 28);
    const extraLength = buffer.readUInt16LE(offset + 30);
    const commentLength = buffer.readUInt16LE(offset + 32);
    const externalAttrs = buffer.readUInt32LE(offset + 38);
    const localOffset = buffer.readUInt32LE(offset + 42);
    if (flags & 0x0001) {
      throw new Error("不支持加密 zip 条目");
    }
    if (compressedSize === 0xffffffff || uncompressedSize === 0xffffffff || localOffset === 0xffffffff) {
      throw new Error("不支持 zip64 条目");
    }
    if (method !== 0 && method !== 8) {
      throw new Error(`不支持的 zip 压缩方法 ${method}`);
    }
    const rawName = buffer
      .subarray(offset + 46, offset + 46 + nameLength)
      .toString("utf8");
    const name = validateRelativeName(rawName);
    offset += 46 + nameLength + extraLength + commentLength;
    if (offset > buffer.length) {
      throw new Error(`zip 中央目录越界: ${name}`);
    }
    if (localOffset + 30 > buffer.length || buffer.readUInt32LE(localOffset) !== 0x04034b50) {
      throw new Error(`zip 本地头损坏: ${name}`);
    }
    const localNameLength = buffer.readUInt16LE(localOffset + 26);
    const localExtraLength = buffer.readUInt16LE(localOffset + 28);
    const localName = buffer
      .subarray(localOffset + 30, localOffset + 30 + localNameLength)
      .toString("utf8");
    if (localName !== rawName) {
      throw new Error(`zip 本地头文件名与中央目录不一致: ${name}`);
    }
    const dataStart = localOffset + 30 + localNameLength + localExtraLength;
    if (dataStart + compressedSize > buffer.length) {
      throw new Error(`zip 数据越界: ${name}`);
    }
    const compressed = buffer.subarray(dataStart, dataStart + compressedSize);
    let data;
    try {
      data = method === 8 ? zlib.inflateRawSync(compressed) : Buffer.from(compressed);
    } catch (error) {
      throw new Error(`zip 解压失败 ${name}: ${error.message}`);
    }
    if (data.length !== uncompressedSize) {
      throw new Error(`zip 条目解压后大小不符: ${name}`);
    }
    if (crc32(data) !== checksum) {
      throw new Error(`zip 条目 CRC32 不符: ${name}`);
    }
    if (entries.has(name)) {
      throw new Error(`zip 条目重复: ${name}`);
    }
    const mode = ((externalAttrs >>> 16) & 0o777) || 0o644;
    entries.set(name, { data, mode });
  }
  return entries;
}

// ---- 归档读取/写盘/解压 ----

function readArchiveFile(archivePath) {
  const buffer = fs.readFileSync(archivePath);
  const name = path.basename(archivePath);
  if (name.endsWith(".tar.gz")) {
    return { buffer, entries: readTarGz(buffer), kind: "tar.gz" };
  }
  if (name.endsWith(".zip")) {
    return { buffer, entries: readZip(buffer), kind: "zip" };
  }
  throw new Error(`不支持的归档后缀（期望 .tar.gz 或 .zip）: ${archivePath}`);
}

function findArchiveInDir(dir) {
  const candidates = [];
  function walk(current, depth) {
    if (depth > 4) {
      return;
    }
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(full, depth + 1);
      } else if (
        entry.isFile() &&
        /^shiori-.+-(linux-x64|windows-x64)\.(tar\.gz|zip)$/.test(entry.name)
      ) {
        candidates.push(full);
      }
    }
  }
  walk(dir, 0);
  if (candidates.length === 0) {
    throw new Error(`目录中找不到发布归档（shiori-<version>-<target>.tar.gz|zip）: ${dir}`);
  }
  if (candidates.length > 1) {
    throw new Error(
      `目录中找到多个发布归档，请显式传入其中一个: ${candidates.map((item) => path.basename(item)).join(", ")}`,
    );
  }
  return candidates[0];
}

function extractEntries(entries, extractDir) {
  const destination = path.resolve(extractDir);
  if (fs.existsSync(destination)) {
    const stat = fs.statSync(destination);
    if (!stat.isDirectory()) {
      throw new Error(`解压目标不是目录: ${destination}`);
    }
    if (fs.readdirSync(destination).length > 0) {
      throw new Error(`解压目标必须为空目录: ${destination}`);
    }
  } else {
    fs.mkdirSync(destination, { recursive: true });
  }
  for (const [name, entry] of entries) {
    validateRelativeName(name);
    const target = path.resolve(destination, ...name.split("/"));
    if (target !== destination && !target.startsWith(destination + path.sep)) {
      throw new Error(`解压路径越界: ${name}`);
    }
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, entry.data);
    if (process.platform !== "win32") {
      fs.chmodSync(target, entry.mode & 0o777 || 0o644);
    }
  }
  return destination;
}

// ---- 校验 ----

function verifyArchiveFile(archivePath, options = {}) {
  const resolved = path.resolve(archivePath);
  let archiveFile = resolved;
  if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory()) {
    archiveFile = findArchiveInDir(resolved);
  }
  if (!fs.existsSync(archiveFile)) {
    throw new Error(`归档不存在: ${archiveFile}`);
  }
  const name = path.basename(archiveFile);
  const nameMatch = /^shiori-(.+)-(linux-x64|windows-x64)\.(tar\.gz|zip)$/.exec(name);
  if (!nameMatch) {
    throw new Error(`归档文件名不符合 shiori-<version>-<target>.tar.gz|zip: ${name}`);
  }
  const [, fileVersion, fileTarget, fileExtension] = nameMatch;
  const expectedExtension = fileTarget === "windows-x64" ? "zip" : "tar.gz";
  if (fileExtension !== expectedExtension) {
    throw new Error(`归档扩展名 ${fileExtension} 与目标 ${fileTarget} 不匹配`);
  }
  const { buffer, entries, kind } = readArchiveFile(archiveFile);
  const archiveSha256 = sha256Hex(buffer);

  let sidecarVerified = null;
  const sidecarPath = `${archiveFile}.sha256`;
  if (fs.existsSync(sidecarPath)) {
    const text = fs.readFileSync(sidecarPath, "utf8").trim();
    const match = /^([0-9a-f]{64})(?:\s+\*?(.+))?$/.exec(text.split(/\r?\n/)[0] ?? "");
    if (!match) {
      throw new Error(`sidecar 校验文件格式非法: ${sidecarPath}`);
    }
    if (match[2] && match[2] !== name) {
      throw new Error(`sidecar 文件名 ${match[2]} 与归档 ${name} 不一致`);
    }
    if (match[1] !== archiveSha256) {
      throw new Error(`sidecar SHA-256 与归档不一致: ${sidecarPath}`);
    }
    sidecarVerified = true;
  }

  for (const required of ["INSTALL.md", "RELEASE.json", "SHA256SUMS"]) {
    if (!entries.has(required)) {
      throw new Error(`归档缺少 ${required}`);
    }
  }
  let release;
  try {
    release = JSON.parse(entries.get("RELEASE.json").data.toString("utf8"));
  } catch (error) {
    throw new Error(`RELEASE.json 不是合法 JSON: ${error.message}`);
  }
  if (release.schema !== RELEASE_SCHEMA) {
    throw new Error(`RELEASE.json schema 字段应为 ${RELEASE_SCHEMA}，实际 ${release.schema}`);
  }
  if (release.version !== fileVersion) {
    throw new Error(`RELEASE.json version=${release.version} 与归档文件名 ${fileVersion} 不一致`);
  }
  if (release.target !== fileTarget) {
    throw new Error(`RELEASE.json target=${release.target} 与归档文件名 ${fileTarget} 不一致`);
  }
  if (typeof release.commit !== "string" || release.commit.length === 0) {
    throw new Error("RELEASE.json 缺少 commit");
  }
  if (typeof release.generated_at !== "string" || Number.isNaN(Date.parse(release.generated_at))) {
    throw new Error("RELEASE.json 缺少合法 generated_at");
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
  if (!Number.isInteger(release.library_schema_version) || release.library_schema_version <= 0) {
    throw new Error("RELEASE.json 缺少合法 library_schema_version");
  }
  if (!release.contract_versions || typeof release.contract_versions !== "object") {
    throw new Error("RELEASE.json 缺少 contract_versions");
  }
  for (const key of REQUIRED_CONTRACT_KEYS) {
    if (typeof release.contract_versions[key] !== "string" || release.contract_versions[key].length === 0) {
      throw new Error(`RELEASE.json contract_versions.${key} 缺失`);
    }
  }
  if (typeof release.upgrade_notes !== "string" || release.upgrade_notes.length === 0) {
    throw new Error("RELEASE.json 缺少 upgrade_notes");
  }
  if (!Array.isArray(release.verified_model_combinations) || release.verified_model_combinations.length === 0) {
    throw new Error("RELEASE.json 缺少 verified_model_combinations");
  }

  const binaryExtension = fileTarget === "windows-x64" ? ".exe" : "";
  for (const stem of ["shiori-core", "shiori", "shiori-mcp", "shiori-search", "shiori-desktop"]) {
    const binaryName = `${stem}${binaryExtension}`;
    if (!entries.has(binaryName)) {
      throw new Error(`归档缺少可执行文件 ${binaryName}`);
    }
  }

  const sumsText = entries.get("SHA256SUMS").data.toString("utf8");
  const listed = new Map();
  for (const rawLine of sumsText.split(/\r?\n/)) {
    if (rawLine.trim() === "") {
      continue;
    }
    const match = /^([0-9a-f]{64})  (.+)$/.exec(rawLine);
    if (!match) {
      throw new Error(`SHA256SUMS 行格式非法: ${rawLine}`);
    }
    const entryName = validateRelativeName(match[2]);
    if (listed.has(entryName)) {
      throw new Error(`SHA256SUMS 重复条目: ${entryName}`);
    }
    listed.set(entryName, match[1]);
  }
  const expectedSummed = [...entries.keys()].filter((entryName) => entryName !== "SHA256SUMS").sort();
  if (listed.size !== expectedSummed.length || expectedSummed.some((entryName) => !listed.has(entryName))) {
    throw new Error("SHA256SUMS 条目集合与归档内容不一致");
  }
  for (const [entryName, expectedHash] of listed) {
    const actualHash = sha256Hex(entries.get(entryName).data);
    if (actualHash !== expectedHash) {
      throw new Error(`SHA256SUMS 校验失败: ${entryName}`);
    }
  }

  if (!Array.isArray(release.artifacts)) {
    throw new Error("RELEASE.json 缺少 artifacts 列表");
  }
  const artifactNames = new Set();
  for (const artifact of release.artifacts) {
    if (
      typeof artifact?.name !== "string" ||
      !Number.isInteger(artifact?.size_bytes) ||
      typeof artifact?.sha256 !== "string"
    ) {
      throw new Error("RELEASE.json artifacts 条目字段不完整");
    }
    const entryName = validateRelativeName(artifact.name);
    if (artifactNames.has(entryName)) {
      throw new Error(`RELEASE.json artifacts 重复: ${entryName}`);
    }
    artifactNames.add(entryName);
    const entry = entries.get(entryName);
    if (!entry) {
      throw new Error(`RELEASE.json artifacts 引用了归档中不存在的文件: ${entryName}`);
    }
    if (entry.data.length !== artifact.size_bytes) {
      throw new Error(`RELEASE.json artifacts 大小不符: ${entryName}`);
    }
    if (sha256Hex(entry.data) !== artifact.sha256) {
      throw new Error(`RELEASE.json artifacts 哈希不符: ${entryName}`);
    }
  }
  const payloadEntries = [...entries.keys()]
    .filter((entryName) => entryName !== "RELEASE.json" && entryName !== "SHA256SUMS")
    .sort();
  if (
    artifactNames.size !== payloadEntries.length ||
    payloadEntries.some((entryName) => !artifactNames.has(entryName))
  ) {
    throw new Error("RELEASE.json artifacts 列表与归档内非元数据文件不一致");
  }

  let extractedDir = null;
  if (options.extractDir) {
    extractedDir = extractEntries(entries, options.extractDir);
  }

  return {
    ok: true,
    archive: archiveFile,
    archive_sha256: archiveSha256,
    kind,
    target: fileTarget,
    version: fileVersion,
    entry_count: entries.size,
    sidecar_verified: sidecarVerified,
    extracted_dir: extractedDir,
    checksum_files: listed.size,
  };
}

// ---- 打包 ----

function parseArgs(argv) {
  const options = {
    target: null,
    binDir: null,
    outDir: null,
    version: null,
    commit: null,
    generatedAt: null,
    verify: null,
    extractDir: null,
    json: false,
    help: false,
  };
  const takesValue = new Set([
    "--target",
    "--bin-dir",
    "--out-dir",
    "--version",
    "--commit",
    "--generated-at",
    "--verify",
    "--extract-dir",
  ]);
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--help" || arg === "-h") {
      options.help = true;
    } else if (arg === "--json") {
      options.json = true;
    } else if (takesValue.has(arg)) {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new UsageError(`${arg} 需要参数值`);
      }
      index += 1;
      if (arg === "--target") options.target = value;
      else if (arg === "--bin-dir") options.binDir = value;
      else if (arg === "--out-dir") options.outDir = value;
      else if (arg === "--version") options.version = value;
      else if (arg === "--commit") options.commit = value;
      else if (arg === "--generated-at") options.generatedAt = value;
      else if (arg === "--verify") options.verify = value;
      else if (arg === "--extract-dir") options.extractDir = value;
    } else {
      throw new UsageError(`未知参数: ${arg}`);
    }
  }
  return options;
}

function gitCommit(root) {
  try {
    return execFileSync("git", ["rev-parse", "HEAD"], {
      cwd: root,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return "unknown";
  }
}

function buildPayloadEntries(root, target, binDir) {
  const extension = target === "windows-x64" ? ".exe" : "";
  const entries = new Map();
  for (const stem of ["shiori-core", "shiori", "shiori-mcp", "shiori-search", "shiori-desktop"]) {
    const fileName = `${stem}${extension}`;
    const sourcePath = path.join(binDir, fileName);
    if (!fs.existsSync(sourcePath) || !fs.statSync(sourcePath).isFile()) {
      throw new Error(`缺少可执行文件: ${sourcePath}`);
    }
    addEntry(entries, fileName, fs.readFileSync(sourcePath), 0o755);
  }
  const installPath = path.join(root, "packaging", "release", "INSTALL.md");
  if (!fs.existsSync(installPath)) {
    throw new Error(`缺少安装说明: ${installPath}`);
  }
  addEntry(entries, "INSTALL.md", fs.readFileSync(installPath), 0o644);
  if (target === "linux-x64") {
    const desktopPath = path.join(root, "packaging", "arch", "shiori.desktop");
    if (fs.existsSync(desktopPath)) {
      addEntry(entries, "share/applications/shiori.desktop", fs.readFileSync(desktopPath), 0o644);
    }
    const icons = [
      ["32x32.png", "share/icons/hicolor/32x32/apps/shiori.png"],
      ["128x128.png", "share/icons/hicolor/128x128/apps/shiori.png"],
      ["128x128@2x.png", "share/icons/hicolor/256x256/apps/shiori.png"],
      ["icon.png", "share/icons/hicolor/512x512/apps/shiori.png"],
    ];
    for (const [sourceName, targetName] of icons) {
      const sourcePath = path.join(root, "apps", "desktop", "src-tauri", "icons", sourceName);
      if (fs.existsSync(sourcePath)) {
        addEntry(entries, targetName, fs.readFileSync(sourcePath), 0o644);
      }
    }
  }
  return entries;
}

function buildReleaseJson({ state, target, version, commit, generatedAt, payloadEntries }) {
  const artifacts = [...payloadEntries.entries()]
    .map(([name, entry]) => ({
      name,
      size_bytes: entry.data.length,
      sha256: sha256Hex(entry.data),
    }))
    .sort((left, right) => left.name.localeCompare(right.name, "en"));
  return {
    schema: RELEASE_SCHEMA,
    version,
    target,
    commit,
    generated_at: generatedAt,
    artifacts,
    contract_versions: {
      core_api: state.info.contracts.core_api,
      mcp: state.info.contracts.mcp,
      design: state.info.contracts.design,
      implementation: state.info.contracts.implementation,
      handbook_02_v1: state.info.contracts.handbook_02_v1,
      handbook_04_acceptance: state.info.contracts.handbook_04_acceptance,
    },
    library_schema_version: state.info.library_schema_version,
    tool_count: state.info.mcp_tools.counts.full_content_write,
    tier_tool_counts: {
      read_only: state.info.mcp_tools.counts.read_only,
      metadata_write: state.info.mcp_tools.counts.metadata_write,
      full_content_write: state.info.mcp_tools.counts.full_content_write,
    },
    tauri_versions: {
      crate: state.info.tauri.crate,
      api: state.info.tauri.api,
      cli: state.info.tauri.cli,
      major_minor: state.info.tauri.major_minor,
    },
    upgrade_notes:
      "升级前停止 Core 并备份库目录；替换二进制后启动 Core 会自动备份 catalog.db 与 library.json 并向前迁移。遇到高于支持的 schema 以退出码 4 拒绝启动且不写入；完整升级、恢复与重建索引步骤见 INSTALL.md。",
    verified_model_combinations: [
      "本地确定性 HTTP 测试 provider（测试用）；真实外部模型未在发布冒烟中验证",
    ],
    test_summary: null,
    build_environment: {
      os: process.platform,
      arch: process.arch,
      node: process.version,
    },
  };
}

function packageRelease(options) {
  if (!TARGETS.includes(options.target)) {
    throw new UsageError(`--target 必须是 ${TARGETS.join(" 或 ")}`);
  }
  const root = REPO_ROOT;
  const state = collectVersionState(root);
  if (!state.ok) {
    throw new Error(`版本一致性检查失败，拒绝打包:\n${state.errors.join("\n")}`);
  }
  const version = options.version ?? state.info.version;
  if (options.version && options.version !== state.info.version) {
    throw new Error(
      `--version=${options.version} 与仓库版本 ${state.info.version} 不一致；请先同步版本或省略 --version`,
    );
  }
  const commit = options.commit ?? gitCommit(root);
  const generatedAt = options.generatedAt ?? new Date().toISOString();
  const generatedDate = new Date(generatedAt);
  if (Number.isNaN(generatedDate.getTime())) {
    throw new UsageError(`--generated-at 不是合法时间: ${generatedAt}`);
  }
  const binDir = path.resolve(options.binDir ?? path.join(root, "target", "release"));
  const outDir = path.resolve(
    options.outDir ?? path.join(root, "target", "release", "bundle", "release"),
  );
  const entries = buildPayloadEntries(root, options.target, binDir);
  const release = buildReleaseJson({
    state,
    target: options.target,
    version,
    commit,
    generatedAt,
    payloadEntries: entries,
  });
  const releaseJsonText = stableStringify(release);
  addEntry(entries, "RELEASE.json", Buffer.from(releaseJsonText, "utf8"), 0o644);

  const checksumLines = [...entries.entries()]
    .map(([name, entry]) => ({ name, sha256: sha256Hex(entry.data) }))
    .sort((left, right) => left.name.localeCompare(right.name, "en"))
    .map(({ name, sha256 }) => `${sha256}  ${name}`);
  addEntry(entries, "SHA256SUMS", Buffer.from(`${checksumLines.join("\n")}\n`, "utf8"), 0o644);

  const extension = options.target === "windows-x64" ? "zip" : "tar.gz";
  const archiveName = `shiori-${version}-${options.target}.${extension}`;
  const mtimeSeconds = Math.floor(generatedDate.getTime() / 1000);
  const archiveBytes =
    options.target === "windows-x64"
      ? writeZip(entries, generatedDate)
      : writeTarGz(entries, mtimeSeconds);
  fs.mkdirSync(outDir, { recursive: true });
  const archivePath = path.join(outDir, archiveName);
  fs.writeFileSync(archivePath, archiveBytes);
  const archiveSha256 = sha256Hex(archiveBytes);
  const sidecarPath = `${archivePath}.sha256`;
  fs.writeFileSync(sidecarPath, `${archiveSha256}  ${archiveName}\n`, "utf8");

  // 立即自校验归档与清单，避免产出损坏工件。
  const verification = verifyArchiveFile(archivePath, {});
  return {
    ok: true,
    version,
    target: options.target,
    archive: archivePath,
    archive_size_bytes: archiveBytes.length,
    archive_sha256: archiveSha256,
    sidecar: sidecarPath,
    bin_dir: binDir,
    out_dir: outDir,
    entry_count: entries.size,
    verification,
    release,
  };
}

function printVerifyResult(result) {
  console.log(`[release] 校验通过: ${result.archive}`);
  console.log(`[release] version=${result.version} target=${result.target} entries=${result.entry_count}`);
  console.log(`[release] archive_sha256=${result.archive_sha256}`);
  console.log(`[release] SHA256SUMS files=${result.checksum_files}`);
  console.log(
    `[release] sidecar=${result.sidecar_verified ? "已校验" : "未提供"} extracted=${result.extracted_dir ?? "-"}`,
  );
}

function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`[release] ${error.message}\n\n${USAGE}`);
    process.exitCode = 2;
    return;
  }
  if (options.help) {
    console.log(USAGE);
    return;
  }
  try {
    if (options.verify) {
      const result = verifyArchiveFile(options.verify, { extractDir: options.extractDir });
      if (options.json) {
        console.log(JSON.stringify(result, null, 2));
      } else {
        printVerifyResult(result);
      }
      process.exitCode = 0;
      return;
    }
    if (options.extractDir) {
      throw new UsageError("--extract-dir 只能与 --verify 一起使用");
    }
    if (!options.target) {
      throw new UsageError("缺少 --target（linux-x64 或 windows-x64），或使用 --verify 校验归档");
    }
    const result = packageRelease(options);
    if (options.json) {
      console.log(JSON.stringify(result, null, 2));
    } else {
      console.log(`[release] version=${result.version} target=${result.target}`);
      console.log(`[release] archive=${result.archive}`);
      console.log(`[release] archive_size_bytes=${result.archive_size_bytes}`);
      console.log(`[release] archive_sha256=${result.archive_sha256}`);
      console.log(`[release] sidecar=${result.sidecar}`);
      console.log(`[release] entries=${result.entry_count}（含 RELEASE.json / SHA256SUMS）`);
      console.log("[release] 自校验通过");
    }
    process.exitCode = 0;
  } catch (error) {
    const prefix = options.verify ? "校验失败: " : "";
    console.error(`[release] ${prefix}${error.message}`);
    process.exitCode = error instanceof UsageError ? 2 : 1;
  }
}

main();
