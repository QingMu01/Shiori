#!/usr/bin/env node
// Arch / CachyOS 打包入口：同步 PKGBUILD 版本并调用 makepkg 生成 .pkg.tar.zst。
//
// 用法：
//   pnpm --dir apps/desktop package:arch
//   pnpm --dir apps/desktop package:arch -- --install
//   pnpm --dir apps/desktop package:arch -- --nodeps

import { execFileSync, spawnSync } from "node:child_process";
import {
  mkdirSync,
  readFileSync,
  readdirSync,
  statSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const archDir = path.join(root, "packaging", "arch");
const pkgbuildPath = path.join(archDir, "PKGBUILD");
const outDir = path.join(root, "target", "release", "bundle", "arch");
const args = process.argv.slice(2);
const wantInstall = args.includes("--install");
const skipDeps = args.includes("--nodeps");

function fail(message) {
  console.error(`[arch] ${message}`);
  process.exit(1);
}

if (process.platform !== "linux") {
  fail("Arch 打包只能在 Linux 上运行");
}

for (const command of ["makepkg", "fakeroot", "pnpm", "cargo"]) {
  const probe = spawnSync(command, ["--version"], { stdio: "ignore" });
  if (probe.error) {
    fail(`找不到 ${command}（需要 Arch/CachyOS 开发环境）`);
  }
}

const appVersion = JSON.parse(
  readFileSync(path.join(root, "apps", "desktop", "package.json"), "utf8"),
).version;
const tauriVersion = JSON.parse(
  readFileSync(
    path.join(root, "apps", "desktop", "src-tauri", "tauri.conf.json"),
    "utf8",
  ),
).version;
if (appVersion !== tauriVersion) {
  fail(`版本不一致：apps/desktop/package.json=${appVersion}，tauri.conf.json=${tauriVersion}`);
}
const cargoVersion = /^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(
  readFileSync(path.join(root, "Cargo.toml"), "utf8"),
)?.[1];
if (appVersion !== cargoVersion) {
  fail(`版本不一致：apps/desktop/package.json=${appVersion}，Cargo.toml=${cargoVersion}`);
}

const pkgbuild = readFileSync(pkgbuildPath, "utf8");
const versionMatch = /^pkgver=(\S+)$/m.exec(pkgbuild);
if (!versionMatch) {
  fail("PKGBUILD 中找不到 pkgver 行");
}
if (versionMatch[1] !== appVersion) {
  writeFileSync(
    pkgbuildPath,
    pkgbuild.replace(/^pkgver=\S+$/m, `pkgver=${appVersion}`),
  );
  console.log(`[arch] 同步 PKGBUILD 版本号 ${versionMatch[1]} → ${appVersion}`);
}

const pkgname = /^pkgname=(\S+)$/m.exec(pkgbuild)?.[1];
if (!pkgname) {
  fail("PKGBUILD 中找不到 pkgname");
}

mkdirSync(outDir, { recursive: true });
const makepkgArgs = ["-f", "-c", "--noconfirm"];
if (skipDeps) {
  makepkgArgs.push("-d");
}

console.log(`[arch] makepkg ${makepkgArgs.join(" ")}（cwd=packaging/arch）`);
try {
  execFileSync("makepkg", makepkgArgs, {
    cwd: archDir,
    stdio: "inherit",
    env: { ...process.env, PKGDEST: outDir },
  });
} catch (error) {
  fail(`makepkg 失败（${error.status ?? error.message}）`);
}

const packagePath = readdirSync(outDir)
  .filter((name) => name.startsWith(`${pkgname}-`) && name.endsWith(".pkg.tar.zst"))
  .map((name) => path.join(outDir, name))
  .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];

if (!packagePath) {
  fail(`没有在 ${path.relative(root, outDir)} 找到 .pkg.tar.zst`);
}

const relativePackage = path.relative(root, packagePath);
console.log(`\n[arch] 打包完成: ${relativePackage}`);
console.log(`[arch] 安装: sudo pacman -U ${relativePackage}`);
console.log(`[arch] 卸载: sudo pacman -Rns ${pkgname}`);

if (!wantInstall) {
  process.exit(0);
}

console.log(`\n[arch] sudo pacman -U --noconfirm ${relativePackage}`);
const install = spawnSync("sudo", ["pacman", "-U", "--noconfirm", packagePath], {
  cwd: root,
  stdio: "inherit",
});
if (install.status !== 0) {
  fail("pacman -U 失败；请在有 root 权限的终端中手动执行上面的命令");
}
console.log(`[arch] 已安装: ${pkgname}`);
