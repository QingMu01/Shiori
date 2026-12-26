#!/usr/bin/env node
// Test layout budgets: keep new tests in modules while letting the total test
// count/lines grow. Existing oversized files and functions get a bounded
// growth allowance in scripts/test-layout-baseline.json.

import fs from "node:fs";
import path from "node:path";

const root = process.cwd();
const baselinePath = path.join(root, "scripts", "test-layout-baseline.json");
const args = new Set(process.argv.slice(2));
const updateBaseline = args.has("--update-baseline");
const jsonOutput = args.has("--json");

const TEST_FILE_TARGET = 1200;
const TEST_FILE_HARD = 1500;
const SUPPORT_FILE_TARGET = 800;
const SUPPORT_FILE_HARD = 1000;
const TEST_FN_TARGET = 300;
const TEST_FN_HARD = 400;

function walk(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full, out);
    } else if (entry.isFile() && entry.name.endsWith(".rs")) {
      out.push(full);
    }
  }
  return out;
}

function isSupportFile(relative) {
  const normalized = relative.split(path.sep).join("/");
  const parts = normalized.split("/");
  const name = parts.at(-1);
  return (
    name === "support.rs" ||
    name === "mod.rs" ||
    parts.some((part) => part === "common" || part.endsWith("_support"))
  );
}

function lineCount(text) {
  if (text.length === 0) return 0;
  const lines = text.split(/\r?\n/);
  return lines.at(-1) === "" ? lines.length - 1 : lines.length;
}

function countBraceDelta(line, state) {
  let depth = 0;
  let i = 0;
  while (i < line.length) {
    if (state.blockDepth > 0) {
      if (line.startsWith("/*", i)) {
        state.blockDepth++;
        i += 2;
      } else if (line.startsWith("*/", i)) {
        state.blockDepth--;
        i += 2;
      } else {
        i++;
      }
      continue;
    }
    if (state.raw !== null) {
      if (line[i] === '"') {
        let hashes = 0;
        while (line[i + 1 + hashes] === "#") hashes++;
        if (hashes >= state.raw) {
          state.raw = null;
          i += 1 + state.rawHashes;
          continue;
        }
      }
      i++;
      continue;
    }
    if (state.string) {
      if (line[i] === "\\") {
        i += 2;
        continue;
      }
      if (line[i] === '"') state.string = false;
      i++;
      continue;
    }
    if (line.startsWith("//", i)) break;
    if (line.startsWith("/*", i)) {
      state.blockDepth = 1;
      i += 2;
      continue;
    }
    if (line[i] === '"') {
      state.string = true;
      i++;
      continue;
    }
    if (line[i] === "r") {
      let j = i + 1;
      while (line[j] === "#") j++;
      if (line[j] === '"') {
        state.raw = j - i - 1;
        state.rawHashes = j - i - 1;
        i = j + 1;
        continue;
      }
    }
    if (line[i] === "{") depth++;
    else if (line[i] === "}") depth--;
    i++;
  }
  return depth;
}

function scanTestFunctions(lines) {
  const functions = [];
  const state = { blockDepth: 0, string: false, raw: null, rawHashes: 0 };
  let depth = 0;
  let pendingTest = false;
  let current = null;
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    const trimmed = line.trim();
    if (depth === 0 && (trimmed === "#[test]" || /^#\[(tokio::)?test\b.*\]$/.test(trimmed))) {
      pendingTest = true;
    }
    if (depth === 0 && pendingTest && /^(pub\s+)?fn\s+([A-Za-z0-9_]+)\s*\(/.test(trimmed)) {
      const name = /^(?:pub\s+)?fn\s+([A-Za-z0-9_]+)/.exec(trimmed)[1];
      current = { name, start: index + 1, startDepth: depth, end: index + 1 };
      pendingTest = false;
    }
    const delta = countBraceDelta(line, state);
    depth += delta;
    if (current) {
      current.end = index + 1;
      if (depth <= current.startDepth) {
        functions.push(current);
        current = null;
      }
    }
    if (depth < 0) depth = 0;
  }
  if (current) functions.push(current);
  return functions;
}

function budgetFor(lines, minimum, ratio) {
  return lines + Math.max(minimum, Math.ceil(lines * ratio));
}

const files = [];
for (const crate of fs.readdirSync(path.join(root, "crates"), { withFileTypes: true })) {
  if (!crate.isDirectory()) continue;
  const testsDir = path.join(root, "crates", crate.name, "tests");
  files.push(...walk(testsDir));
}
files.push(...walk(path.join(root, "apps", "desktop", "src-tauri", "tests")));
files.sort();

const scannedFiles = [];
const scannedFunctions = [];
for (const full of files) {
  const relative = path.relative(root, full);
  const text = fs.readFileSync(full, "utf8");
  const lines = text.split(/\r?\n/);
  const support = isSupportFile(relative);
  const linesCount = lineCount(text);
  scannedFiles.push({ path: relative, lines: linesCount, support });
  for (const fn of scanTestFunctions(lines)) {
    scannedFunctions.push({
      path: relative,
      name: fn.name,
      lines: fn.end - fn.start + 1,
    });
  }
}

if (updateBaseline) {
  const fileBaseline = {};
  const fnBaseline = {};
  for (const file of scannedFiles) {
    const hard = file.support ? SUPPORT_FILE_HARD : TEST_FILE_HARD;
    if (file.lines > hard) {
      fileBaseline[file.path] = {
        max_lines: budgetFor(file.lines, file.support ? 150 : 200, 0.1),
        support: file.support,
      };
    }
  }
  for (const fn of scannedFunctions) {
    if (fn.lines > TEST_FN_HARD) {
      fnBaseline[`${fn.path}::${fn.name}`] = {
        max_lines: budgetFor(fn.lines, 50, 0.1),
      };
    }
  }
  const baseline = {
    generated_by: "node scripts/check-test-layout.mjs --update-baseline",
    files: Object.fromEntries(Object.entries(fileBaseline).sort(([a], [b]) => a.localeCompare(b))),
    functions: Object.fromEntries(
      Object.entries(fnBaseline).sort(([a], [b]) => a.localeCompare(b)),
    ),
  };
  fs.writeFileSync(baselinePath, JSON.stringify(baseline, null, 2) + "\n");
  console.log(
    `test layout baseline updated: ${Object.keys(fileBaseline).length} files, ${Object.keys(fnBaseline).length} long functions`,
  );
  process.exit(0);
}

const baseline = fs.existsSync(baselinePath)
  ? JSON.parse(fs.readFileSync(baselinePath, "utf8"))
  : { files: {}, functions: {} };
const errors = [];
const warnings = [];
const fileReport = [];

for (const file of scannedFiles) {
  const entry = baseline.files[file.path];
  const hard = file.support ? SUPPORT_FILE_HARD : TEST_FILE_HARD;
  const target = file.support ? SUPPORT_FILE_TARGET : TEST_FILE_TARGET;
  if (entry) {
    if (file.lines > entry.max_lines) {
      errors.push(
        `${file.path}: ${file.lines} lines exceeds baseline budget ${entry.max_lines}; split a module before adding more`,
      );
    }
  } else if (file.lines > hard) {
    errors.push(`${file.path}: new ${file.support ? "support" : "test"} file exceeds ${hard} lines (${file.lines})`);
  } else if (file.lines > target) {
    warnings.push(`${file.path}: ${file.lines} lines is above the ${target}-line target`);
  }
  fileReport.push({ path: file.path, lines: file.lines, support: file.support });
}

for (const fn of scannedFunctions) {
  const key = `${fn.path}::${fn.name}`;
  const entry = baseline.functions[key];
  if (entry) {
    if (fn.lines > entry.max_lines) {
      errors.push(`${key}: test function ${fn.lines} lines exceeds baseline budget ${entry.max_lines}`);
    }
  } else if (fn.lines > TEST_FN_HARD) {
    errors.push(`${key}: new test function exceeds ${TEST_FN_HARD} lines (${fn.lines})`);
  } else if (fn.lines > TEST_FN_TARGET) {
    warnings.push(`${key}: test function ${fn.lines} lines is above the ${TEST_FN_TARGET}-line target`);
  }
}

const scannedPaths = new Set(scannedFiles.map((file) => file.path));
for (const stale of Object.keys(baseline.files)) {
  if (!scannedPaths.has(stale)) {
    errors.push(`baseline file entry is stale (file removed/split): ${stale}`);
  }
}
const seenFunctions = new Set(scannedFunctions.map((fn) => `${fn.path}::${fn.name}`));
for (const stale of Object.keys(baseline.functions)) {
  if (!seenFunctions.has(stale)) {
    errors.push(`baseline function entry is stale (function removed/split): ${stale}`);
  }
}

if (jsonOutput) {
  console.log(
    JSON.stringify(
      {
        files: fileReport.length,
        tests: scannedFunctions.length,
        errors,
        warnings,
      },
      null,
      2,
    ),
  );
} else {
  for (const warning of warnings) console.warn(`warning: ${warning}`);
  for (const error of errors) console.error(`error: ${error}`);
  console.log(
    `test layout: ${fileReport.length} Rust test files, ${scannedFunctions.length} test functions, ${errors.length} errors, ${warnings.length} warnings`,
  );
}
if (errors.length > 0) process.exit(1);
