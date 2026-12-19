<h1 align="center">
  <img src="brand/shiori-wordmark.svg" width="320" alt="Shiori" />
</h1>

Shiori 是一个面向 AI 的资产存储、理解、检索与交付系统。

Shiori 把资产的事实、内容、版本与权限集中在单一 Core 进程。AI 通过 MCP 操作资产库，人类通过桌面 UI 观察、授权、校验和处理例外。大部分时间由 AI 操作，Core、MCP 和后台任务在 UI 关闭时照常工作。

> 当前已完成阶段 0.1–1.2（MVP 试用版）、阶段 1.3、阶段 2（元数据与监督）与阶段 3.1（内容与生命周期）：`docs/contracts/` 冻结 Core API（v0.19）与 MCP（v0.14）契约，`crates/shiori-api` 提供契约类型与客户端；`shiori-core` 提供常驻 daemon、权威存储/版本/权限/审计/outbox、导入/受控上传与预览、`single`/`grid`/`explicit`/`files` 帧模式与自动切分检测、模型分析调度/预算/覆盖（`semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr` 与长序列语义分段/部分覆盖）、派生向量存储与读时查询向量、混合检索（查询理解、别名/软意图、词法/文本向量/视觉向量、帧级结果、视觉近似副本合并、确定性融合与可选多模态重排、集合/系列过滤、缺失字段键集翻页与扩展 facet）、元数据修订/字段策略/人工值保护/复核/回退、资产关系、标签归一化与自动晋升（含换版失效与按批回滚）、受控词表、集合、审计读取、`jobs.list`，以及内容与生命周期（`replace_content`、`set_frame_structure`、`frame_structure.detect`、`move`、`trash`/`restore`、`restore_version`、可调整回收站保留期与提前清除/GC）；库格式为 schema v12。`shiori` CLI 提供 Core/会话/导入根/导入/上传/预览/检索/分析/维护/资产内容/保留策略/元数据/集合/字段策略/标签晋升/受控词表/审计/任务查询命令，`crates/shiori-mcp` 提供独立 stdio MCP 适配器（6 个只读工具、2 个元数据写工具与 6 个内容写工具，共 14 个，按会话档位裁剪为 6/8/14）与预览/内容资源；桌面端为 Tauri 2 + Vue 3 界面（会话与授权、活动与审计、任务、导入与切分确认、整理、集合、分析进度、管理设置）。检索评估见[阶段 1.3c 评估报告](docs/reports/v1-retrieval-eval.md)。阶段 3.2 及之后的交付运维、单机发布与完整版能力尚未实现；系统设计见[设计书](docs/DESIGN.md)，技术选型与交付计划见[实现与交付计划](docs/IMPLEMENTATION.md)。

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
  shiori-api/    Core API 契约类型、协议信封与同步客户端
  shiori-core/   Core 库与 shiori-core 常驻进程（库/运行目录、会话、权限、事件、样本、导入/上传/切分检测、分析调度、混合检索、内容与生命周期、保留策略、元数据/集合/策略/审计）
  shiori-cli/    CLI 可执行文件 shiori（Core 生命周期、会话、导入根、导入、上传、资产内容、保留策略、预览、检索、分析、维护、元数据、集合与管理设置）
  shiori-mcp/    MCP 适配器可执行文件 shiori-mcp（6 个只读工具、2 个元数据写工具、6 个内容写工具与 content/preview 资源）
apps/desktop/    Tauri 2 + Vue 3 + TypeScript + Vite + Tailwind CSS + daisyUI 监督界面（pnpm）
brand/           Shiori 书签图标、手写字标与组合预览
packaging/arch/  Arch Linux / CachyOS 的 PKGBUILD 与桌面文件
scripts/         仓库辅助脚本（Arch 打包入口等）
docs/            系统设计、实现计划、接口契约（docs/contracts/）与评估报告（docs/reports/）
.github/         CI 工作流
```

## 当前范围

第一版面向单机、单库，支持多个本地 AI 会话并发；运行时实现静态图和帧序列，模型使用可插拔的外部 provider 接口。交付范围、暂缓能力和扩展顺序见[实现与交付计划](docs/IMPLEMENTATION.md)。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | 系统设计基准：定位、架构、数据模型、帧与序列、三档能力、MCP 接口、检索与 AI 体验 |
| [Core API 契约](docs/contracts/core-api.md) | Core 本地传输、鉴权、方法、错误码、存储/幂等语义、合成样本与预览指纹 |
| [MCP 契约](docs/contracts/mcp.md) | MCP 适配器 stdio 行为、8 个工具 schema、工具可见性与 list_changed、资源 URI 与错误映射 |
| [实现与交付计划](docs/IMPLEMENTATION.md) | 技术基线、各阶段依赖、试用版至完整版的交付范围 |
| [阶段 1.3c 混合检索评估报告](docs/reports/v1-retrieval-eval.md) | 词法基线与混合检索在冻结查询集上的指标、阈值断言、新鲜度验收与复现命令 |
| 实施手册 | [MVP 试用版](docs/handbook/01-mvp.md) · [v1 单机版](docs/handbook/02-v1.md) · [扩展与协作](docs/handbook/03-full.md) · [验收与设计覆盖表](docs/handbook/04-acceptance.md) |
| [AGENTS.md](AGENTS.md) | 仓库开发约定：工程设计边界、实现与测试、注释、临时文件、Git 约定 |

## 开发

需要 Rust、Node.js、pnpm，以及 Tauri 的平台构建依赖。Windows 使用 WebView2；Debian/Ubuntu 的依赖与 CI 一致：

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev patchelf
```

已完成阶段 0.1–1.2（MVP 试用版：契约文档、`shiori-api` 类型/客户端、合成样本、入库与预览、只读检索与只读 MCP）、阶段 1.3（`single`/`grid`/`explicit`/`files` 帧模式、模型分析调度/预算/覆盖率、画面文字 OCR、长序列语义分段与部分覆盖、派生向量与读时查询向量、混合检索与查询理解/帧级结果/评估、索引消费暂停维护；详见[评估报告](docs/reports/v1-retrieval-eval.md)）、阶段 2（元数据写工具 `update_metadata`/`update_collections`、字段策略与人工值保护、复核与回退、集合、标签晋升与回滚、受控词表、审计读取、任务列表、集合/系列过滤与缺失字段键集翻页，以及桌面端监督界面）与阶段 3.1（受控上传会话、导入预演与自动切分检测、内容替换/帧结构更新/移动/删除恢复/历史版本恢复、保留期调整与提前清除/GC、MCP 14 个工具、CLI 内容/上传/保留命令，以及桌面导入与切分确认界面）。阶段 3.2 及之后的交付能力尚未实现。

```bash
# 启动库（默认后台运行，日志写入 <runtime>/core.log）
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime core start --library /tmp/shiori-library
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime core status
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime session issue \
  --subject agent --adapter cli --client demo --tier read_only --json

# 添加导入根、预演并提交导入，再生成与读取预览
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime import-root add /path/to/samples --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime import plan \
  --root-id <root-id> --manifest /path/to/manifest.json --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime import commit \
  --draft-id <draft-id> --wait --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime preview get \
  --asset-id <asset-id> --kind filmstrip --output /tmp/filmstrip.png
# 受控一次性上传：为指定 AI 会话创建上传会话、分块写入并封存，再用 --upload-id 导入
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime upload create \
  --session-id <session-id> --target-placement /incoming --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime upload put \
  --upload-id <upload-id> --path atlas.png --file ./atlas.png --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime upload seal --upload-id <upload-id> --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime import plan \
  --upload-id <upload-id> --manifest /path/to/manifest.json --preview-background dark --json

# 检索：JSON/文本输出、filters JSON 或文件、资产级或帧级结果
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime search "向上爆发" --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime search \
  --filters '{"transparent":true}' --result-level frame --json

# 元数据与集合：检查/修改/回退/复核，管理集合、字段策略、标签晋升、受控词表与审计
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime metadata update \
  --asset-id <asset-id> --expected-metadata-revision 1 --patch '{"description":"补写描述"}' --dry-run --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime collection create --name 特效 --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime field-policy list --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime audit read --limit 20 --json

# 内容与生命周期：检测帧结构、替换内容、修改帧结构、移动、移入回收站/恢复、恢复历史版本与保留策略
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime asset detect \
  --root-id <root-id> --source a/upward_burst.png --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime asset set-frame-structure \
  --asset-id <asset-id> --expected-version <version-id> \
  --frame-structure /path/to/frame_structure.json --dry-run --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime asset move \
  --asset-id <asset-id> --placement /effects/burst --dry-run --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime asset trash \
  --asset-id <asset-id> --expected-version <version-id> --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime asset restore \
  --asset-id <asset-id> --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime retention set \
  --trash-retention-seconds 604800 --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime retention purge \
  --asset-id <asset-id> --dry-run --json

# 分析：配置模型 provider/预算/策略，批量提交与查看覆盖和用量
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis provider set \
  --provider-id demo --endpoint http://127.0.0.1:8080 --model demo-model --version 1 \
  --capabilities semantic_analysis,text_embedding,visual_embedding,ocr --cost-cents-per-call 1 --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis settings set \
  --daily-budget-cents 1000 --max-concurrency 2 --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis policy set \
  --task-kind semantic_analysis --enabled true --trigger manual --provider-id demo --outbound-authorized true --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis preview \
  --task-kind semantic_analysis --asset-class frame_sequence --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis submit \
  --task-kind semantic_analysis --asset-class frame_sequence --wait --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis coverage --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime analysis usage --json

# 仅暂停/恢复 outbox、索引与预览派生消费；分析派发与读时查询向量继续可用
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime maintenance pause-index
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime maintenance resume-index

cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime core stop

# 前台直接运行 Core daemon
cargo run -p shiori-core -- --library /tmp/shiori-library --runtime-dir /tmp/shiori-runtime

# 用会话启动独立 stdio MCP 适配器：两项环境变量必需；read_only 会话暴露 6 个只读工具，metadata_write 暴露 8 个，full_content_write 暴露 14 个（含 update_metadata、update_collections 与 6 个内容写工具）与 content/preview 资源
SHIORI_RUNTIME_DIR=/tmp/shiori-runtime \
SHIORI_SESSION_TOKEN=<session-token> \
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
