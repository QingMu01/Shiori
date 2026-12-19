<h1 align="center">
  <img src="brand/shiori-wordmark.svg" width="320" alt="Shiori" />
</h1>

Shiori 是一个面向 AI 的资产存储、理解、检索与交付系统。

Shiori 把资产的事实、内容、版本与权限集中在单一 Core 进程。AI 通过 MCP 操作资产库，人类通过桌面 UI 观察、授权、校验和处理例外。大部分时间由 AI 操作，Core、MCP 和后台任务在 UI 关闭时照常工作。

> 当前已完成阶段 0.1–3.3（v1 单机版）：`docs/contracts/` 维护 Core API（v0.23）与 MCP（v0.17）契约；`crates/shiori-api` 提供契约类型与客户端；`shiori-core` 提供常驻 daemon、权威存储/版本/权限/审计/outbox、导入/受控上传与预览、`single`/`grid`/`explicit`/`files` 帧模式与自动切分检测、模型分析调度/预算/覆盖、派生向量与混合检索、元数据修订/字段策略/复核回退/集合/标签晋升/受控词表、内容与生命周期/保留策略，以及输出根/受控导出与另存、人工审批、备份校验与恢复、索引重建、任务诊断和 Core 重启/升级；库格式为 schema v14。`shiori` CLI 提供生命周期、会话、导入、上传、资产内容、检索、分析、维护、元数据、审计与任务查询，以及输出根/导出/另存/审批/备份恢复/索引重建/诊断/重启升级命令；`crates/shiori-mcp` 提供独立 stdio 与鉴权回环 HTTP 两种传输的 15 个工具（6 个只读、2 个元数据写与 7 个内容写，按会话档位裁剪为 6/8/15）与预览/内容资源；桌面端为 Tauri 2 + Vue 3 界面（连接/启动/停止/重启独立 Core、会话与授权、审批、活动与审计、任务与交付、导入与切分确认、整理与导出/另存、集合、分析进度、索引重建与诊断、管理设置）。检索评估见[阶段 1.3c 评估报告](docs/reports/v1-retrieval-eval.md)，安装与升级说明见[INSTALL.md](packaging/release/INSTALL.md)，2026-12-20 本地实测验收记录见[验收与设计覆盖表](docs/handbook/04-acceptance.md)，发布验证与待填 CI/跨平台项见[发布记录](docs/release/v1.md)。阶段 4.1 及之后的完整版能力尚未实现；系统设计见[设计书](docs/DESIGN.md)，技术选型与交付计划见[实现与交付计划](docs/IMPLEMENTATION.md)。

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
  shiori-core/   Core 库与 shiori-core 常驻进程（库/运行目录、会话、权限、事件、样本、导入/上传/切分检测、分析调度、混合检索、内容与生命周期、保留策略、元数据/集合/策略/审计、输出根/导出/另存/审批/备份恢复/索引维护与诊断）
  shiori-cli/    CLI 可执行文件 shiori（Core 生命周期/重启/升级、会话、导入根、导入、上传、资产内容、保留策略、预览、检索、分析、维护、元数据、集合、策略、审计、输出根、导出、审批、备份与任务诊断）
  shiori-mcp/    MCP 适配器可执行文件 shiori-mcp（stdio 与鉴权回环 HTTP；6 个只读工具、2 个元数据写工具、7 个内容写工具与 content/preview 资源）
apps/desktop/    Tauri 2 + Vue 3 + TypeScript + Vite + Tailwind CSS + daisyUI 监督界面（pnpm）
brand/           Shiori 书签图标、手写字标与组合预览
packaging/arch/  Arch Linux / CachyOS 的 PKGBUILD 与桌面文件
packaging/release/ 安装与使用说明（INSTALL.md）
scripts/         仓库辅助脚本（check-versions.mjs、package-arch.mjs、package-release.mjs、release-smoke.mjs）
docs/            系统设计、实现计划、接口契约（docs/contracts/）、验收手册（docs/handbook/）、发布记录（docs/release/）与评估报告（docs/reports/）
.github/         CI 工作流（Linux/Windows 构建、发布工件与冒烟、Arch 打包）
```

## 当前范围

第一版面向单机、单库，支持多个本地 AI 会话并发；运行时实现静态图和帧序列，模型使用可插拔的外部 provider 接口。交付范围、暂缓能力和扩展顺序见[实现与交付计划](docs/IMPLEMENTATION.md)。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | 系统设计基准：定位、架构、数据模型、帧与序列、三档能力、MCP 接口、检索与 AI 体验 |
| [Core API 契约](docs/contracts/core-api.md) | Core 本地传输、鉴权、方法、错误码、存储/幂等语义、合成样本与预览指纹 |
| [MCP 契约](docs/contracts/mcp.md) | MCP 适配器 stdio/HTTP 行为、15 个工具 schema、工具可见性与 list_changed、资源 URI 与错误映射 |
| [实现与交付计划](docs/IMPLEMENTATION.md) | 技术基线、各阶段依赖、试用版至完整版的交付范围 |
| [v1 安装与使用说明](packaging/release/INSTALL.md) | 发布工件校验、安装/升级/备份恢复、MCP 配置与已知限制 |
| [v1 发布记录](docs/release/v1.md) | 版本/契约/工件对齐、本地 Linux 实测与归档哈希、干净环境冒烟、升级恢复演练与待填 CI/跨平台项 |
| [阶段 1.3c 混合检索评估报告](docs/reports/v1-retrieval-eval.md) | 词法基线与混合检索在冻结查询集上的指标、阈值断言、新鲜度验收与复现命令 |
| 实施手册 | [MVP 试用版](docs/handbook/01-mvp.md) · [v1 单机版](docs/handbook/02-v1.md) · [扩展与协作](docs/handbook/03-full.md) · [验收与设计覆盖表](docs/handbook/04-acceptance.md) |
| [AGENTS.md](AGENTS.md) | 仓库开发约定：工程设计边界、实现与测试、注释、临时文件、Git 约定 |

## 开发

需要 Rust、Node.js、pnpm，以及 Tauri 的平台构建依赖。Windows 使用 WebView2；Debian/Ubuntu 的依赖与 CI 一致：

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev patchelf
```

已完成阶段 0.1–1.2（MVP 试用版：契约文档、`shiori-api` 类型/客户端、合成样本、入库与预览、只读检索与只读 MCP）、阶段 1.3（`single`/`grid`/`explicit`/`files` 帧模式、模型分析调度/预算/覆盖率、画面文字 OCR、长序列语义分段与部分覆盖、派生向量与读时查询向量、混合检索与查询理解/帧级结果/评估、索引消费暂停维护；详见[评估报告](docs/reports/v1-retrieval-eval.md)）、阶段 2（元数据写工具 `update_metadata`/`update_collections`、字段策略与人工值保护、复核与回退、集合、标签晋升与回滚、受控词表、审计读取、任务列表、集合/系列过滤与缺失字段键集翻页，以及桌面端监督界面）、阶段 3.1（受控上传会话、导入预演与自动切分检测、内容替换/帧结构更新/移动/删除恢复/历史版本恢复、保留期调整与提前清除/GC、6 个 MCP 内容工具、CLI 内容/上传/保留命令，以及桌面导入与切分确认界面）、阶段 3.2（输出根与授权、受控导出/原子发布/交付记录、另存为新资产、人工审批、备份校验与恢复、索引重建、任务诊断、Core 重启升级与桌面管理界面，桌面连接页可启动独立 Core、状态页可停止/重启）与阶段 3.3（MCP 回环 HTTP、版本对齐/发布打包/首搜冒烟脚本、CI 发布工件、安装说明与发布记录）；库 schema 为 v14，MCP 工具面为 15 个（6/8/15）。阶段 4.1 及之后的完整版能力尚未实现；2026-12-20 本地 Linux 实测记录已写入[验收手册](docs/handbook/04-acceptance.md)与[发布记录](docs/release/v1.md)，Windows 原生运行、Arch 实机安装、GitHub Actions 实跑与发布版桌面二进制仍待验证。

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

# 输出根、受控导出、另存与人工审批（输出根与授权由管理员登记；导出/另存经管理通道示例）
mkdir -p /tmp/shiori-output
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime output-root add \
  --path /tmp/shiori-output --label demo --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime output-root grant \
  --session-id <session-id> --root-id <root-id> --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime export create \
  --root-id <root-id> --relative-dir burst \
  --items '[{"asset_id":"<asset-id>"}]' --wait --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime export list --status delivered --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime asset save-as \
  --asset-id <asset-id> --wait --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime approval policy get --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime approval list --status pending --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime approval decide \
  --approval-id <approval-id> --decision approve --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime approval execute \
  --approval-id <approval-id> --json

# 备份、恢复、索引重建、任务诊断与 Core 重启/升级
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime backup create \
  --destination /tmp/shiori-backup --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime backup verify \
  --path /tmp/shiori-backup --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime backup restore \
  --backup-path /tmp/shiori-backup --target-path /tmp/shiori-restored --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime maintenance rebuild-index \
  --scope all --wait
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime job diagnose --json
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime core restart
cargo run -p shiori-cli -- --runtime-dir /tmp/shiori-runtime core upgrade \
  --core-bin <new-shiori-core-path>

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

# 用会话启动独立 stdio MCP 适配器：两项环境变量必需；read_only 会话暴露 6 个只读工具，metadata_write 暴露 8 个，full_content_write 暴露 15 个（含 update_metadata、update_collections 与 7 个内容/交付工具，含 export_assets）与 content/preview 资源
SHIORI_RUNTIME_DIR=/tmp/shiori-runtime \
SHIORI_SESSION_TOKEN=<session-token> \
cargo run -p shiori-mcp

# 鉴权回环 HTTP MCP（仅字面量回环地址；token 只从环境变量读取）
SHIORI_SESSION_TOKEN=<session-token> \
cargo run -p shiori-mcp -- http --runtime-dir /tmp/shiori-runtime \
  --listen 127.0.0.1:0 --allow-origin http://localhost:1420 --ready-file /tmp/shiori-runtime/mcp-ready.json

# 安装前端依赖并启动 Tauri 窗口
pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev
```

构建与检查：

```bash
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p shiori-desktop --locked
pnpm --dir apps/desktop tauri build --debug --no-bundle
node scripts/check-versions.mjs --json
```

发布工件与校验（需要 Node.js 24；实际发布结果记录在[发布记录](docs/release/v1.md)）：

```bash
# 打包 Linux/Windows 工件（需先完成对应 release 构建；工件包含 RELEASE.json、SHA256SUMS 与 INSTALL.md）
node scripts/package-release.mjs --target linux-x64 --bin-dir target/release --out-dir dist --json
# --verify 可接归档文件或包含唯一归档的目录（目录中有多个归档时需显式指定归档文件）
node scripts/package-release.mjs --verify dist --extract-dir /tmp/shiori-release --json
# 在干净解压目录执行首个搜索任务冒烟（Core+CLI+stdio/HTTP MCP）
node scripts/release-smoke.mjs --bin-dir /tmp/shiori-release --platform linux --output smoke-linux-x64.json
```

安装、升级、备份恢复与 MCP 配置见 [packaging/release/INSTALL.md](packaging/release/INSTALL.md)；CI 的 Linux/Windows 原生 `release`/`release-smoke` 与 Arch 容器任务定义在 [.github/workflows/ci.yml](.github/workflows/ci.yml)。

## Arch / CachyOS 打包

在 Arch 或 CachyOS 上，打包入口会同步版本号并调用 `makepkg` 生成可直接交给 pacman 的 `.pkg.tar.zst`：

```bash
pnpm --dir apps/desktop install
pnpm --dir apps/desktop package:arch
sudo pacman -U target/release/bundle/arch/shiori-*.pkg.tar.zst
```

也可以追加 `--install` 让脚本调用 `sudo pacman -U`。打包需要本地已有 `makepkg`、`base-devel` 与 PKGBUILD 中声明的构建和运行依赖。当前配方面向 x86_64；CI 的 `arch-package` job 会在 Arch Linux 容器中构建同一个包并上传为 artifact。

修改文档或开始编码前，请先阅读 [AGENTS.md](AGENTS.md)。
