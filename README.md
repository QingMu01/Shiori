<h1 align="center">
  <img src="brand/shiori-wordmark.svg" width="320" alt="Shiori" />
</h1>

Shiori 是一个面向 AI 的资产存储、理解、检索与交付系统。

Shiori 把资产的事实、内容、版本与权限集中在单一 Core 进程。AI 通过 MCP 操作资产库，人类通过桌面 UI 观察、授权、校验和处理例外。大部分时间由 AI 操作，Core、MCP 和后台任务在 UI 关闭时照常工作。

> 当前已建立 hello-world 空白骨架，尚未实现业务功能。系统设计见[设计书](docs/DESIGN.md)，技术选型与交付计划见[实现与交付计划](docs/IMPLEMENTATION.md)。

## 设计重点

- **单一权威**：只有 Core 修改权威状态（元数据、版本、内容、权限、审计）；UI、MCP、CLI 和 Worker 都通过 Core 工作。
- **三档能力**：`read_only`、`metadata_write`、`full_content_write`，按操作效果划分权限。帧结构、FPS、位置等改动属于内容写。
- **AI 优先**：MCP 是一等入口；UI 负责监督、授权、校验和例外处理，不是 AI 运行的前提。
- **内容不可变、元数据可审计**：内容和结构变化产生新版本，旧版本可复现；删除进入默认保留 7 天的回收站。
- **帧序列模型**：`FrameMap` 与 `Sequence` 描述网格、显式图集和多文件序列；帧是版本化视图，不物理拆分源图。
- **面向 AI 的检索**：结构化过滤、词法检索、文本与视觉向量、帧级索引和渐进式预览相结合。
- **可扩展的资产类型**：第一版实现静态图和帧序列；视频、音频、3D、Spine/Live2D 通过类型注册、文件包和派生能力接入。

## 架构概览

```text
AI 客户端 ──MCP──> MCP 适配器 ─┐
人类 ──────UI────> Tauri UI ───┼── Core API ──> Core daemon（唯一权威）
脚本/管理员 ──CLI──────────────┘                     ├─ 权威数据库 + 内容寻址存储
                                                     └─ Workers / 派生索引
```

## 技术栈

- **语言**：Core、CLI、MCP 适配器使用 Rust。
- **UI**：Tauri 2 桌面应用，前端使用 Vue 3、TypeScript、Vite、Tailwind CSS 4 和 daisyUI 5（pnpm）；与 Core 分进程运行。
- **平台**：Linux 和 Windows；本地通信在 Linux 使用 UDS/回环 HTTP，在 Windows 使用命名管道/回环 HTTP。
- **存储**：SQLite（WAL）权威目录 + 本地内容寻址文件仓库。
- **构建**：[.github/workflows/ci.yml](.github/workflows/ci.yml) 使用 GitHub Actions 的 Linux、Windows 原生 runner 矩阵。

## 仓库结构

```text
crates/
  shiori-core/   Core 库与 shiori-core 可执行文件占位
  shiori-cli/    CLI 可执行文件 shiori
  shiori-mcp/    MCP 适配器可执行文件 shiori-mcp
apps/desktop/    Tauri 2 + Vue 3 + TypeScript + Vite + Tailwind CSS + daisyUI 桌面壳（pnpm）
brand/           Shiori 书签图标、手写字标与组合预览
packaging/arch/  Arch Linux / CachyOS 的 PKGBUILD 与桌面文件
scripts/         仓库辅助脚本（Arch 打包入口等）
docs/            系统设计与实现计划
.github/         CI 工作流
```

## 当前范围

第一版面向单机、单库，支持多个本地 AI 会话并发；运行时实现静态图和帧序列，模型使用可插拔的外部 provider 接口。交付范围、暂缓能力和扩展顺序见[实现与交付计划](docs/IMPLEMENTATION.md)。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | 系统设计基准：定位、架构、数据模型、帧与序列、三档能力、MCP 接口、检索与 AI 体验 |
| [实现与交付计划](docs/IMPLEMENTATION.md) | 技术基线、各阶段依赖、试用版至完整版的交付范围 |
| 实施手册 | [MVP 试用版](docs/handbook/01-mvp.md) · [v1 单机版](docs/handbook/02-v1.md) · [扩展与协作](docs/handbook/03-full.md) · [验收与设计覆盖表](docs/handbook/04-acceptance.md) |
| [AGENTS.md](AGENTS.md) | 仓库开发约定：工程设计边界、实现与测试、注释、临时文件、Git 约定 |

## 开发

需要 Rust、Node.js、pnpm，以及 Tauri 的平台构建依赖。Windows 使用 WebView2；Debian/Ubuntu 的依赖与 CI 一致：

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev patchelf
```

当前骨架只打印进程占位信息或显示 Hello world 页面，不包含数据库、Core API、MCP 协议或业务 UI。

```bash
# 三个 Rust 可执行文件
cargo run -p shiori-core
cargo run -p shiori-cli
cargo run -p shiori-mcp

# 安装前端依赖并启动 Tauri 窗口
pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev
```

构建与检查：

```bash
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
pnpm --dir apps/desktop tauri build --debug --no-bundle
```

## Arch / CachyOS 打包

在 Arch 或 CachyOS 上，打包入口会同步版本号并调用 `makepkg` 生成可直接交给 pacman 的 `.pkg.tar.zst`：

```bash
pnpm --dir apps/desktop install
pnpm --dir apps/desktop package:arch
sudo pacman -U target/release/bundle/arch/shiori-*.pkg.tar.zst
```

也可以追加 `--install` 让脚本调用 `sudo pacman -U`。打包需要本地已有 `makepkg`、`base-devel` 与 PKGBUILD 中声明的构建和运行依赖。当前配方面向 x86_64；CI 的 `arch-package` job 会在 Arch Linux 容器中构建同一个包并上传为 artifact。

修改文档或开始编码前，请先阅读 [AGENTS.md](AGENTS.md)。
