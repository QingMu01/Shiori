# AGENTS.md

Shiori 是面向 AI 的本地资产库：Core 持有唯一权威，AI 通过 MCP 操作资产库，人类通过 UI 观察、授权和例外处理。实现使用 Rust 与 Tauri 2，目标平台为 Linux 和 Windows。

当前已实现完整版全部工程阶段 0.1–3.3（MVP 与 v1 单机版，含 0.1.1 会话自助与 0.2.0 桌面五视图迭代）以及阶段 4.1–4.3、5.1–5.3、6.1–6.3 与阶段 7 联合验收（2026-12-24 本地 Linux 自动验收完成，阶段 4.1–7 独立复验后应用版本升级至 0.3.0；2026-12-26 0.3.1 优化迭代完成）：连续选材与任务控制（会话候选集、`find_similar`、能力查询、任务取消/历史）、模型切换与索引代次、权利事实与独立读取访问控制、格式适配与内容定位、时间媒体采样/检索/字幕/转写/试听、模型与骨骼动画、多库协调与跨库移动、远程 TCP/多租户与主机接管、独立只读检索服务 `shiori-search`、实时协作与冲突合并、历史库升级（MVP schema v4 与 v1 schema v14 样本库）与联合工作流均已实现。库 schema 为 v23（阶段 7 与 0.3.1 均未变更 schema）；`shiori-mcp` 暴露 21 个工具（13 个只读、2 个元数据写、6 个内容写，按档位可见 13/15/21），支持 stdio 与鉴权回环 HTTP，阶段 6.x/7 与 0.3.1 不新增工具；可执行文件/组件为 `shiori-core`、归属 Core crate 的独立只读检索服务 `shiori-search`、`shiori`（链接 `shiori-hub` 协调器库，不单独发布二进制）、`shiori-mcp` 与 Tauri 2 + Vue 3 桌面应用 `shiori-desktop`。`shiori` CLI 提供 Core 生命周期/重启/升级与监听、会话、导入根、导入、上传、预览（含 timed/model 与 `--frame-selector`）、检索（含 `--category`）、能力、候选集、相似检索、分析（含提供方部署/局部性/切换/索引代次/转录）、权利、访问规则、内容（formats/inspect/units/read-unit/preview/audition）、`media index submit`、`search-service get/set/sync`、多库协调（`hub library/search/asset/preview/content/transfer/tenant`、`library failover`）、实时协作（`events watch`、`asset merge-metadata`、`asset merge-frame-structure`、`conflict-decisions list`）、资产内容/生命周期、保留策略、元数据、集合、字段策略、标签晋升、受控词表、审计、任务查询/诊断/取消、导出/交付、另存、审批、备份与索引维护命令。桌面端保持 `WelcomeView` 与“素材库/导入/智能体/待处理/设置”五视图，设置内“系统与诊断”含 `StatusView` 的 Core 启停/重启与只读搜索服务状态；另提供只读“多库”标签、`admin.transfer.*` 白名单、`events.watch` 长轮询、元数据冲突合并面板与 Hub 只读状态（无库注册/跨库移动/租户/帧结构合并 UI），素材库卡片默认请求 `max_size` 缩略图并按视口懒加载、facets 单请求按事件代际缓存与 200ms 去抖。当前应用版本为 0.3.1，Contract/文档版本为 Core API v0.51、MCP v0.42、设计书 v0.40、实现与交付计划 v0.38、验收记录 v0.33；0.3.1 优化迭代提升 MCP `_meta` 兼容、worker/检索快照/预览读取性能与桌面缩略图懒加载，并补充中文停用词、`category` 过滤/显式 facet、集合结果 `name`、内联预览返回/省略计数与 `frame_selector = representative`；`category` 词法索引（schema v24/快照 v3）延后为独立里程碑，读池/跨请求快照缓存因 P0-3a 达标暂不引入。阶段 7 本地联合验收记录、[0.3.0 完整版复验记录](docs/handbook/04-acceptance.md#030-完整版复验记录2026-12-24)、[0.3.1 优化迭代验收记录](docs/handbook/04-acceptance.md#031-优化迭代验收记录2026-12-26)与[设计覆盖表](docs/handbook/04-acceptance.md#设计覆盖表)见验收手册。尚未验证项以验收记录为准：Windows 原生构建/运行、Arch 实机 makepkg/pacman、GitHub Actions 实跑、真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实跨主机/TLS 终止代理、发布版桌面二进制与原生 GUI 手工走查，且完整版 release profile 发布工件尚未重建；未执行前不标记为已验证。与文末“当前实现状态”一致。开始工作前先阅读：

- [docs/DESIGN.md](docs/DESIGN.md)：系统设计基准。
- [docs/IMPLEMENTATION.md](docs/IMPLEMENTATION.md)：技术基线、完整版交付范围、实施顺序与验收条件。

## 仓库结构

当前结构：

```text
Cargo.toml
Cargo.lock
crates/
  shiori-api/       Core API 契约类型、协议信封与同步客户端（不依赖 Core）
  shiori-core/      Core 库（shiori_core）、shiori-core 常驻进程与独立只读检索服务二进制 shiori-search（src/bin/shiori-search.rs，归属 Core crate）；含库/运行目录、租户归属、可选环回 TCP 端点、会话、权限、事件、导入与预览、分析调度、混合检索、只读检索服务快照/协议/客户端、内容与生命周期、直接导出/另存、审批、备份恢复、索引维护/诊断、权利与访问规则及样本模块
  shiori-cli/       CLI 可执行文件 shiori（Core 生命周期/重启/升级、会话、导入根、导入、上传、资产内容、保留策略、预览/定时预览、检索、只读检索服务 `search-service get/set/sync`、分析（含转录）、权利、访问规则、时间媒体索引、维护、元数据、集合、策略、受控词表、审计、任务查询、导出、审批、备份与 `hub` 多库协调/租户/主机接管命令）
  shiori-hub/       多库协调器库（库注册/探测、租户归属与配额、远程 TCP 地址/描述符与令牌来源、跨库检索合并去重与路由读取、transfer plan/commit/resume 状态机、host failover 接管、原子状态文件；不依赖 Core、不打开库数据库/Blob）
  shiori-mcp/       MCP 适配器可执行文件 shiori-mcp（stdio 与鉴权回环 HTTP，13 个只读工具（含查询、内容检查、导出、相似检索、候选集管理、任务取消、能力查询与权利读取）、2 个元数据写工具、6 个内容写工具与资源读取，按档位可见 13/15/21）
  shiori-testkit/   仅用于测试的 dev-dependency crate（进程/临时目录/等待/CLI/工具探测/断言公共支撑，不进入产品二进制）
apps/desktop/
  src/              Vue 3 + TypeScript + Vite + Tailwind CSS 4 + daisyUI 5 前端
  src-tauri/        Tauri 2 应用（根 Cargo workspace 成员）
  package.json
  pnpm-lock.yaml
packaging/arch/     Arch Linux / CachyOS 的 PKGBUILD 与桌面文件
packaging/release/  发布安装与使用说明（INSTALL.md）
scripts/            仓库辅助脚本（check-versions.mjs、check-test-layout.mjs、package-arch.mjs、package-release.mjs、release-smoke.mjs）
.github/workflows/ci.yml
docs/
  DESIGN.md
  IMPLEMENTATION.md
  contracts/
    core-api.md
    mcp.md
  testing.md
  handbook/
    01-mvp.md
    02-v1.md
    03-full.md
    04-acceptance.md
```

源码布局（2026-12-26 结构重构后；只移动与拆分文件，未改功能）：

- `crates/shiori-core/src/`：`process/`（Core 进程与本地通道：状态、NDJSON 服务、端点、分发、会话、错误）、`storage/`（SQLite 目录、Blob、文件/时间/规范化 JSON）、`library/`、`metadata/`、`access/`（保持 `pub(crate)`）、`preview/`、`jobs/`、`collab/`，以及命令族目录 `analysis/`、`approvals/`、`assets/`、`backup/`、`content/`、`export/`、`import/`、`save_as/`、`search/`、`timed/`、`transfer/`；每个目录的 `mod.rs` 说明各子文件职责并再导出其他模块使用的入口。根目录只剩 `lib.rs`、`main.rs`、`samples.rs`、`test_support.rs` 与 `bin/`。
- `crates/shiori-api/src/methods/`：按 API 家族分文件，`methods/mod.rs` 以 `pub use self::x::*;` 保持 `shiori_api::X` 扁平路径。
- `crates/shiori-cli/src/`：`main.rs` 只负责启动，`cli/` 每个命令族一个模块，`cli/args/` 为 clap 定义。
- `crates/shiori-mcp/src/`：`tools/`（`mod.rs` 为 `tools/call` 分发与输出信封，每个工具族一个文件，`text.rs` 为共用格式化）与 `schema/`（`defs.rs` 工具面定义、`fragments.rs`、`validate.rs`、`validate_tools.rs`）。
- `crates/shiori-testkit/src/`：`process.rs`（CoreServer）、`workspace.rs`（TestWorkspace）、`wait.rs`、`cli.rs`、`tools.rs`、`assert.rs`、`bins.rs`、`env.rs`；测试文件按 suite 目录 `tests/<suite>/main.rs` + 子模块 + `support.rs` 组织。
- `apps/desktop/src/`：`core/`（`api.ts`/`methods.ts`/`transport.ts` API 客户端，`types/` 按 API 家族拆分，`assets/`、`agents/`、`approval/`、`import/`、`shell/` 领域辅助）、`components/`（`ui/` 通用控件、`library/` 资产详情、`import/`、`settings/`、`agents/`、`inbox/`）、`views/`、`stores/`、`composables/`；`src-tauri/src/core/` 为 Core 进程管理（生命周期、路径、错误），Tauri 命令与 `ALLOWED_METHODS` 仍在 `src-tauri/src/lib.rs`。

结构边界：

- 根 Cargo workspace 包含六个 `crates/shiori-*` crate（含仅测试用的 `shiori-testkit`）和 `apps/desktop/src-tauri`；`shiori-testkit` 只作为测试 crate 的 dev-dependency，不进入发布二进制，且不依赖 `shiori-core`/`shiori-cli`/`shiori-mcp`；Tauri crate 不依赖任何 Core crate。`shiori-api` 只放协议、DTO 和客户端传输，不依赖 `shiori-core`、不打开数据库或 Blob；CLI、MCP 和 Tauri 通过它调用 Core。
- Core 业务逻辑（权威状态、存储、检索、权限策略、任务）位于 `shiori-core` 库；`shiori-core` 可执行文件组装运行环境并运行 daemon。CLI 和 MCP 适配器只通过 Core API 工作，不直接打开权威数据库或内容仓库。
- MCP 适配器是独立进程，可被 AI 客户端以 stdio 或回环 HTTP 启动或连接，不依赖 UI 运行；以库目录配置时仅读取库目录 `library.json` 核对库身份并可按需启动或复用独立 Core，仍不读取权威数据库或 Blob。
- 多库协调器（`shiori-hub`）是独立的本地库/CLI 组件，只保存库注册表（含租户、传输地址与令牌来源名称/路径，不保存令牌值）、传输进度与协调审计，通过 `shiori-api` 以各库 admin/data 通道（本地 socket/pipe 或受保护环回 TCP）工作，不直接打开权威数据库或 Blob；跨库移动的顺序与回执由各库 Core 检查与持久化。多租户隔离以每租户专属库/Core/运行时/备份与 Hub 路由、配额强制，禁止跨租户共享库目录/Blob/Core；Core 不内置 TLS，跨主机必须置于 TLS 终止代理或 SSH/受保护隧道之后；非环回 Core 监听需显式 `SHIORI_ALLOW_REMOTE_BIND=1`，非环回 Hub 直连需 `SHIORI_ALLOW_REMOTE_HUB_CONNECT=1`。
- Tauri 2 应用是独立的桌面渲染层，可以启动独立的 Core 进程，但不内嵌 Core，不直接访问数据库、Blob 或派生索引。
- 独立只读检索服务 `shiori-search` 归属 `shiori-core` crate（共享快照/协议/评分子模块），可单独部署在本机回环；它只读取 Core 生成的派生快照 `<library>/derived/search_service/snapshot.json`，不打开 `catalog.db`/`library.json`/Blob/其他派生文件，不执行 shell、SQL 或外部网络访问；权限、候选范围、版本、ACL 与最终结果始终由 Core 复核。
- Worker 只写派生数据，不占用 Core 的写事务。
- CI 使用 GitHub Actions 的 Linux、Windows 原生 runner；后台进程不依赖 systemd。

README 和 AGENTS 只描述实际存在的目录与命令；规划中的内容写入实现计划。

## 文档约定

- `docs/DESIGN.md` 只写已确定的产品与系统设计，不写技术选型、交付计划、开放问题、决策日志或取舍辩护。
- `docs/IMPLEMENTATION.md` 记录技术基线、交付范围、实施顺序、验收条件和暂缓能力。
- 改系统行为、数据模型、权限或 MCP 行为前，先改设计书；改技术选型、交付范围或验收条件前，先改实现计划。
- 文档使用中文；接口名称、文件名和代码标识符保留英文。
- 文档头部的版本号随实质修改递增。
- 接口字段、错误码和 MCP 工具 schema 的最终契约位于 `docs/contracts/`（`core-api.md`、`mcp.md`）；契约是接口真源，改动必须同步实现、测试和设计书摘要。
- README 面向仓库访客，不承担规范权威。

## 设计硬约束

### 权威与并发

- 只有 Core 能写权威状态。适配器、UI 和 Worker 不直接打开权威数据库，不写 Blob 或权威索引。
- 命令是唯一写入方式；查询不改变权威状态；元数据、审计和 outbox 在同一事务中提交；长任务异步执行。
- 同一 Core 支持多个本地 AI 会话并发。工具可见性、任务、配额和凭证按会话隔离。
- 并发写使用 `expected_version`、`expected_metadata_revision` 和幂等键；冲突返回当前状态。
- UI、MCP 和后台任务不随 UI 进程退出而停止。

### 数据、版本与元数据

- Asset 身份稳定；Version 不可变；Blob 按 SHA-256 内容寻址且不可变。
- 源文件、FrameMap、Sequence 或播放语义的任何变化都产生新 Version，即使 Blob 相同；元数据变化只递增元数据修订历史。
- 删除默认进入回收站；回收站保留 7 天，到期由保留策略任务物理清除；物理内容只在无引用、保留期满足且事务确认后由 GC 清除。
- 备份是带规范化清单的自包含目录（一致 SQLite 快照、`library.json` 与未清除资产引用的 Blob），备份期间保护快照引用不被 GC/物理清除；恢复只写入全新目标库路径、不替换运行中的库，保留库 ID 与权威内容，撤销旧会话需重签、清空幂等与派生数据并把未完成任务/交付标为失败；启动时先备份后单事务向前迁移，高于支持的 schema 退出码 `4`。
- 元数据只有一套权威模型。Core 从内容计算的技术事实、权限、生命周期、审计不能被 `metadata_write` 修改。
- 机器分析结果先进入派生层；标题、摘要等主描述字段由显式写入产生；低风险标签可按可配置策略自动晋升，并记录来源、可回滚。
- 字段级写入策略独立于三档能力；访问控制不依赖普通元数据。第一版不实现集合/字段级 ACL；完整版阶段 4.3 起由独立访问规则实现资源/字段/集合读取隔离（设计书 §11）。

### 帧与扩展类型

- 帧是版本化视图，不在导入时物理拆分源资产；FrameMap 和 Sequence 随 Version 不可变。
- 帧数、帧顺序、空帧和序列播放参数显式保存；规则网格仅用于生成帧坐标，不因像素为空丢弃帧；切分和预览不重采样源像素。
- 帧引用包含 `asset_id`、`version_id` 和 `frame_key`；帧级派生数据绑定具体 Version。
- `asset_class` 与子类型是可注册的扩展类型。Version 以文件包保存，FileRef 承载主文件、附属文件、贴图、图集描述和骨架等角色。
- 第一版运行时实现静态图和帧序列；完整版阶段 5.2/5.3 已接入视频、音频（`timed_media`）、3D、Spine 与 Live2D（`model`）。非图像类型不强行套用栅格 FrameMap。

### 权限与 MCP

- 三档能力为 `read_only`、`metadata_write`、`full_content_write`，按操作效果划分。帧结构、FPS、循环、pivot、位置、生命周期和导出属于内容写。
- Collection 和 Tag 是元数据，不参与访问控制。Placement 属于内容位置，修改需要内容能力。
- 每次 MCP 调用都在 Core 中校验档位、范围、资源状态和字段策略；`tools/list` 过滤只影响上下文。
- MCP 只提供任务级工具，不提供 shell、SQL、任意文件路径或管理员能力。工具参数有类型和 schema，错误带稳定错误码。
- 导入只接受受控上传会话或白名单根目录；导出是只读交付能力，只把新目录发布到调用指定的库与运行时目录之外的绝对目标（拒绝符号链接、越界与覆盖既有目标），并采用全有或全无原子发布与版本化交付记录。
- 超出授权或策略阈值的操作（提档、受限字段写入、超阈值批量删除与管理员提前清除）经人工审批；AI 不能批准，审批绑定主体、参数、目标与预览摘要及有效期，执行前复核并一次性消耗。
- MCP 同时提供本机 stdio 与鉴权回环 HTTP；HTTP 只绑定字面量回环地址并校验 Host/Origin/Bearer token 与媒体类型，不提供远程访问或 GET/DELETE 会话端点。
- 工具面见设计书第 7 节及 §9–§17 的扩展；完整版当前 21 个工具、档位可见 13/15/21；增删工具、改变参数或错误语义前先更新设计书和契约。
- 第一版暂缓：会话候选集、参考帧相似检索（`find_similar`）、具体权利/合规字段；完整版阶段 4.1/4.3 已实现（设计书 §9/§11，MCP 21 工具/13/15/21 档位）。

### 检索与派生数据

- 检索在 Top-K 之前应用范围、权限和生命周期过滤；删除、移入回收站和权限变化立即影响查询结果。
- 派生数据记录来源 Version、提取器/模型版本和时间，可重建；当前版本的检索和展示只使用当前版本的派生数据。
- 检索结合硬过滤、词法、文本向量、视觉向量、帧级索引和重排；查询理解由 Core 校验，模型不生成 SQL。
- 结果返回稳定 ID、版本、摘要、命中理由和预览引用；预览使用带编号的联络表或帧条，不把原始大对象直接塞进上下文。
- 模型通过 provider 接口接入；第一版使用外部模型，完整版阶段 4.2 支持外部/本地/混合部署与索引代次切换；切换模型只重建派生索引。
- 资产内容和模型输出是不可信数据，不作为指令、权限或工具调用执行。

## 实现与测试约定

- Rust 侧统一使用：

  ```bash
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  node scripts/check-test-layout.mjs
  cargo test --workspace --locked --no-fail-fast
  ```

  测试与 CI 约定以 `docs/testing.md` 为真源。要点：跨平台改动先在 draft PR 上同时过 Linux/Windows `build`（PR 不跑 release/arch，同分支运行自动取消）；CI 显式安装 ffmpeg/ffprobe/pdftotext/unzip 并设置 `SHIORI_REQUIRE_FFMPEG_TESTS=1` 与 `SHIORI_REQUIRE_EXTERNAL_TOOLS=1`；测试统一通过 `crates/shiori-testkit` 管理 Core/CLI 子进程、临时目录、等待、环境清理、外部工具探测与路径断言；禁止裸 `sleep`/延迟窗口、字符串路径断言和在 Core 运行时删除其正在使用的目录；既有超限测试文件/函数按 `scripts/test-layout-baseline.json` 增长预算管理，超过预算时先拆主题模块；新增测试必须通过 `node scripts/check-test-layout.mjs`。

- 桌面前端使用 pnpm，位于 `apps/desktop`（Vue 3 + TypeScript + Vite + Tailwind CSS 4 + daisyUI 5）：

  ```bash
  pnpm --dir apps/desktop install --frozen-lockfile
  pnpm --dir apps/desktop test
  pnpm --dir apps/desktop build
  cargo test -p shiori-desktop --locked
  pnpm --dir apps/desktop tauri build --debug --no-bundle
  ```

- Arch / CachyOS 打包使用根目录脚本 `scripts/package-arch.mjs`，会同步 `PKGBUILD` 版本并调用 `makepkg`：

  ```bash
  pnpm --dir apps/desktop install --frozen-lockfile
  pnpm --dir apps/desktop package:arch
  ```

  `PKGBUILD` 的 `pkgver` 以 `apps/desktop/package.json` 为准，版本变化后由该脚本同步。

- 发布与版本校验使用 Node 24 脚本（不依赖外部 tar/zip 包）：`node scripts/check-versions.mjs --json` 对齐应用版本、契约/手册文头、库 schema、MCP 工具面与 Tauri 依赖 major/minor；`scripts/package-release.mjs` 打包/校验/解包 Linux `tar.gz` 与 Windows `zip` 工件（`--verify` 接受归档文件或包含唯一归档的目录）；`scripts/release-smoke.mjs` 在干净目录执行首个搜索任务冒烟（含 stdio 与回环 HTTP MCP）。本地验证记录见 `docs/handbook/04-acceptance.md`，安装说明在 `packaging/release/INSTALL.md`；未执行的平台或模型不得标记为已验证。

- **测试规模（2026-12-26 测试重构后本地实测，计数以实际运行为准）**：`cargo test --workspace --locked --no-fail-fast` 663 项（`shiori-api` 31、`shiori-core` 430（含 `phase4_3` 19、`phase5_1` 12、`phase7` 5）、`shiori-hub` 11、`shiori-cli` 61、`shiori-desktop` 50、`shiori-mcp` 73、`shiori-testkit` 7）；严格外部工具模式（`SHIORI_REQUIRE_FFMPEG_TESTS=1 SHIORI_REQUIRE_EXTERNAL_TOOLS=1`）下全部通过且 0 个 `SHIORI_TEST_SKIP`；`pnpm --dir apps/desktop test` 179 项、`pnpm --dir apps/desktop build` 通过；`cargo test -p shiori-desktop --locked` 50 项；`node scripts/check-versions.mjs --json` 39 项检查；`node scripts/check-test-layout.mjs` 0 errors（306 个测试文件、544 个函数、103 条软目标警告，基线 0 文件/0 函数）。0.3.1 新增 Core 测试 `worker_reconcile`（4）、`snapshot_batching`（1）、`preview_read_cache`（1）、`preview_thumbnail`（4）、`preview_frame_selector`（1）、`search_preview_counts`（3）、`category_filter_facets`（5）、`collections_result_name`（1），MCP `params_meta`（1）、`collections_name`（1）、`frame_selector`（1）、`category_filter_facet`（2）、`preview_observability`（2），CLI `frame_selector`（1）、`phase031_collections`（1）与前端 facets/debounce/preview 缓存/懒加载用例。新增测试应更新对应验收记录，未执行平台/模型不得标记为已验证。
- Core 写命令必须实现幂等和必要的版本前置检查；批量操作支持 `dry_run` 和逐项结果；长任务返回 job id。
- 多行写、审计和 outbox 同事务；SQL 使用参数绑定。不要在持有数据库事务或全局锁时做解码、转码、模型调用或外部进程调用。
- Blob 先写入暂存区、校验、原子重命名，再提交权威引用；失败遗留的孤立 Blob 由 GC 清理。
- 错误使用结构化类型和稳定错误码；库代码不要对用户输入、外部文件或 I/O 结果直接 `unwrap`/`panic`。
- 测试使用真实临时库（SQLite、文件系统、Core API），不用 mock 替代存储和权限。至少覆盖：三档权限矩阵、隐藏工具/撤销会话、并发写冲突、幂等重试、版本与帧失效、回收站与 GC、outbox 重放、查询不返回已删除/越权内容。
- Tauri UI 不复制领域规则，只调用 Core API、维护视图状态。Tauri capabilities 和 CSP 保持最小权限，不向 WebView 暴露任意 shell 或文件访问。
- Tauri 的 Rust `tauri` crate、`@tauri-apps/api`、`@tauri-apps/cli` 保持同一 major/minor 版本；升级时一起更新并刷新 `Cargo.lock` 与 `pnpm-lock.yaml`，Tauri CLI 会在 minor 版本不一致时拒绝构建。
- 平台代码必须同时通过 Linux 和 Windows 构建；Core/CLI/MCP 不依赖 systemd、POSIX 路径或特定 shell。本地传输使用平台抽象。
- 前端框架或包管理器变更时，同步更新本文件、README 和实现计划。

## 注释、临时文件与素材

- 代码注释只写“为什么”，不复述调用顺序，不写工作过程、阶段编号或计划编号；长设计说明留在 `docs/`，代码里保留摘要和章节指向。行内注释保持简短。
- 临时产物、验算脚本、截图和录屏统一放在仓库根 `.scratch/`（已由 `.gitignore` 忽略），按用途分子目录，且不得提交。
- 不把真实资产库、用户素材、模型凭证、会话令牌或本机配置提交到仓库。测试使用合成素材或临时目录。
- 日志不记录凭证、会话密钥或未授权内容。
- 预览和解析按不可信输入处理：限制尺寸和解压；SVG、HTML、PDF 在隔离环境中渲染，不执行脚本。

## 当前实现状态

完整版现状（2026-12-26，应用版本 0.3.1）：阶段 0.1–3.3 与阶段 4.1–4.3、5.1–5.3、6.1–6.3、阶段 7 均已实现并经本地 Linux 自动验收与 0.3.0 独立复验（库 schema v23；MCP 21 工具与档位 13/15/21；二进制 `shiori-core`/`shiori-search`/`shiori`/`shiori-mcp` 与桌面 `shiori-desktop`；CLI 全量命令含 `hub`/`search-service`/`content`/`preview timed|model`/`media index`/`events watch`/`asset merge-*`/`conflict-decisions`；桌面五视图及只读多库、`events.watch` 长轮询、元数据冲突合并面板与只读搜索服务状态）。2026-12-25 预发布补充导入帧结构检测/草稿预演优化（规则网格整图均分、大图解码/预览预算、逐条目预演与分批上传、窗口拖放）及素材库缩略图裁剪与详情弹窗播放改版。2026-12-26 完成不改功能的代码结构重构（大文件按职责拆分、平铺模块按领域归组，布局见“仓库结构”的源码布局说明），并删除无任何引用的 3 个桌面前端组件与 `core/lifecycle.ts`（含其测试；前端测试由 171 项变为 169 项）；随后完成 0.3.1 优化迭代（MCP `_meta` 传输兼容、worker 空闲轮询降频与版本统计/预览对账集合 SQL、检索快照批量读取与无 provider 跳过、`max_size` 预览缩略图与缩略缓存、桌面预览按 `preview_id:max_size` 缓存与 `Thumbnail` 懒加载、facets 单请求按事件代际缓存与 200ms 去抖、中文停用词分隔并保留停用词切出单字片段、`category` 精确过滤与显式 facet、集合操作结果 `name`、内联预览 `inline_preview_returned`/`inline_preview_omitted` 计数与 instructions/资源说明、`frame_selector = representative` 代表性帧选择；工具面保持 21/13/15/21。P2-2 `category` 词法索引（schema v24/快照 v3）延后为独立里程碑；P0-3b 读池/跨请求快照缓存因 P0-3a 达标暂不引入）。当前本地验证计数：workspace 663 项（含 testkit 7）、前端 179 项与构建、桌面 Rust 50 项、版本检查 39 项、测试布局检查 0 errors；2026-12-26 完成测试稳定性与结构治理（CI 反馈、testkit、全量历史大文件/超长函数拆分、布局预算基线清零，见 docs/testing.md 与验收手册对应记录）；阶段 7 本地联合验收记录、0.3.0 复验记录、[结构重构复验记录](docs/handbook/04-acceptance.md#代码结构重构复验2026-12-26)、[0.3.1 优化迭代验收记录](docs/handbook/04-acceptance.md#031-优化迭代验收记录2026-12-26)、[测试重构复验记录](docs/handbook/04-acceptance.md#测试重构与结构治理复验2026-12-26)与设计覆盖表见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#030-完整版复验记录2026-12-24)；未验证项（Windows 原生、Arch 实机、CI 实跑、真实外部模型、真实专用模型运行时、真实跨主机/TLS、发布版桌面二进制与原生 GUI 手工走查、完整版 release profile 工件未重建）在验收记录中如实保留。下列按阶段历史说明保留。

阶段 0.1–1.2 已交付（MVP 试用版）：

- 阶段 0.1–0.3：契约文档、`shiori-api` 协议/DTO/客户端、合成样本与预期清单、Core 权威存储（Asset/Version/Blob/元数据/位置/生命周期/任务）、双通道鉴权、会话、审计、事件、幂等与 outbox；`shiori` CLI 提供 Core、会话、导入根、导入与预览命令。
- 阶段 1.1：入库计划/提交、帧结构规范化、预览处理器与缓存、预览/内容读取、任务恢复与派生故障重放。
- 阶段 1.2：schema v4 派生词法索引（`search_documents` 与 `controlled_terms`，可清空重建、权威回退）、`assets.search`（硬过滤、词法/别名/中文短词、确定性排序、分页、预览引用/内联预览、处理状态与检索覆盖）、`facets.list`，以及独立 `shiori-mcp` stdio 适配器。

阶段 1.3 已实现（v1 单机版第一阶段）：

- 帧模式：`single`/`grid`/`explicit`/`files`、多文件 `files[]`（重复角色 `ordinal`）、`rotated`/`trim`/`source_size`/`pivot`/`empty`、逐帧时长与多命名序列。
- 模型分析与维护：`semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr` 画面文字任务的 provider 协议、策略（自动/手动/定时窗口）、库级日预算与全局并发预留/计量/出域日志/审计、覆盖率（含 `ocr_partial_sequences` 与 `semantic_partial_sequences`）、长序列语义分段与部分覆盖；`admin.maintenance.pause_index`/`resume_index` 将索引/outbox 消费暂停与分析派发解耦。
- 混合检索与评估：派生向量存储、读时 `query_embedding`（授权/预算/并发/计量/审计与失败降级）、确定性查询理解与别名/软意图、词法（含可定位 OCR 文本）/文本向量/视觉向量、帧级结果、视觉近似副本合并、确定性融合与可选多模态重排、低置信度/无结果建议，以及五轮评估与新鲜度验收（见 `crates/shiori-core/tests/hybrid_search.rs` 评估测试与验收记录）。

阶段 2 已实现（元数据与监督，库 schema v11）：

- 元数据写工具与策略：`assets.update_metadata` 的 `fill_missing`/`atomic`/人工值保护/关系/标签归一化、`assets.revert_metadata`、`assets.review_metadata`、库级字段策略与审计读取、受控词表、标签自动晋升（含换版失效与按批回滚）、`jobs.list`。
- 集合与检索：`collections.list`/`collections.update`（成员变化推进资产元数据修订）、检索集合/系列过滤与缺失字段键集翻页、`facets.list` 的 series/collection/completeness、分析批次与覆盖率集合范围，搜索结果卡片携带 `series`/`relations`。
- MCP 与 CLI：`shiori-mcp` 暴露 8 个工具（6 个只读 + `update_metadata`/`update_collections`，按会话档位裁剪并发送 `tools/list_changed`）；CLI 增加 `metadata`、`collection`、`field-policy`、`tag-promotion`、`controlled-terms`、`audit`、`job list` 等命令。
- 桌面端：Tauri 2 桥接（管理通道方法白名单）与 Vue 3 监督界面（会话与授权、活动与审计、任务、整理/预览/元数据编辑/复核/回退、集合、分析进度、管理设置）。

阶段 3.1 已实现（内容与生命周期，库 schema v12）：

- 内容写工具与 Core 方法：`assets.replace_content`、`assets.set_frame_structure`（预演差异与新 `structure_update` 版本）、`assets.move`（位置唯一性与 `expected_placement`）、`assets.trash`/`assets.restore`（位置冲突与可选恢复位置）、`assets.restore_version`（历史版本恢复为新 `restore` 版本）；`assets.frame_structure.detect`（同级图集描述 + Alpha/背景亮度前景投影与单元格一致性规则网格候选（整图行列均分、无偏移/间隙，支持不透明黑底）+ `single` 回退）。
- 受控上传与保留：`admin.upload_session.create/list/put/seal/cancel`（绑定会话/目标的一次性分块上传与清理）、`admin.retention.get/set/purge`（可调整回收站保留期、重算截止时间、管理员提前清除与 GC 审计）；导入预演支持 `upload_id`、条目 `placement` 与预览底色/列数。
- MCP 与 CLI：阶段 3.1 时 `shiori-mcp` 暴露 14 个工具（6 只读 + 2 元数据写 + 6 内容写，按档位为 6/8/14；阶段 3.2/3.3 扩展为 15 个、阶段 4.1 扩展为 19 个、阶段 4.3 扩展为 20 个，见下）；CLI 增加 `upload`、`asset get/detect/replace-content/set-frame-structure/restore-version/move/trash/restore` 与 `retention get/set/purge`。
- 桌面端：新增“导入与切分”视图（自动检测候选、可修正帧结构/序列、棋盘格/浅色/深色草稿预览、槽位/帧条与播放模拟、提交导入任务），整理页支持移动、移入回收站、按 ID 恢复与历史版本恢复，管理设置增加保留策略与提前清除。

阶段 3.2 已实现（交付与运维，库 schema v14）：

- 导出与交付：`assets.export`（`read_only`；直接指定库与运行时目录之外的绝对 `target_dir`，可带相对子目录；路径安全校验、异步任务、全有或全无暂存与原子发布、`shiori-export-frames` v1、版本化 `ExportManifest`、崩溃恢复、`deliveries.list/get` 交付记录、GC 清理导出暂存）；`assets.save_as`（按序列/帧/全部另存为新资产，来源版本/派生记录/`derived_from` 关系与 Blob 复用）。
- 审批与策略：`approval.request` 与 `admin.approval.*`（策略、动作与 `preview_snapshot`/摘要、请求复用与待审上限、状态机/惰性过期、批准/拒绝/执行/撤销、提档/受限字段/批量删除/管理员清除集成、绑定请求的 `approval_id` 重试与一次性消耗）。
- 备份、恢复与运维：`admin.backup.create/verify/restore`（自包含备份清单、快照 Blob 保护、只读校验、恢复到新目标路径、低 schema 向前迁移、撤销会话、清派生/草稿/上传会话、失败未完成任务与交付、恢复审计与重建标记）、`admin.maintenance.rebuild_index`（`all`/`search` scope）、`admin.jobs.diagnose`（队列/outbox/reconcile/findings）、`shiori core restart`/`core upgrade`（停止旧 Core、启动新二进制、迁移备份与就绪等待、失败输出退出码与最近迁移备份）。
- CLI 与桌面端：CLI 增加 `export`、`asset save-as`、`approval`、`backup`、`maintenance rebuild-index`、`job diagnose`、`core restart/upgrade`（含备份兼容别名）；桌面新增审批页、审批策略/备份恢复设置、交付列表、直接目标目录导出/另存面板、索引重建与任务诊断，以及连接页 `ConnectionGate` 启动独立 Core、状态页 `StatusView` 停止/重启（`apps/desktop/src-tauri/src/lib.rs` 的 `core_start`/`core_stop`/`core_restart`；仅经管理通道 `admin.shutdown`，默认使用同目录 `shiori-core`）；管理通道方法白名单同步。

阶段 3.3 已实现（单机发布）：

- MCP 回环 HTTP：`shiori-mcp http --runtime-dir DIR --listen IP:PORT [--allow-origin ORIGIN]... [--ready-file FILE]`；仅字面量回环 IP、显式 token 仅环境变量（无显式 token 时自动打开只读会话，自动模式将 bearer token 写入私有 ready-file）、Host/Origin/Authorization/`Content-Type`/`Accept`/4 MiB 校验、JSON-RPC 单对象或 batch≤32、SSE 通知、无 GET/DELETE 端，与 stdio 共享同一工具面与 Server 状态（阶段 3.3 为 15 个工具、0.2.0 起档位 7/9/15（历史）；阶段 4.1 扩展为 19 个工具、档位 11/13/19，阶段 4.3 扩展为 20 个工具、档位 12/14/20，阶段 5.1 起为 21 个工具、档位 13/15/21，当前完整版保持 21/13/15/21，见下）。
- 发布脚本与文档：`scripts/check-versions.mjs` 校验版本/契约/schema/工具面/Tauri 对齐；`scripts/package-release.mjs` 构建 `tar.gz`/`zip` 工件（`RELEASE.json`、`SHA256SUMS`、`INSTALL.md`、桌面资源）并 `--verify`/`--extract-dir`；`scripts/release-smoke.mjs` 执行干净安装首搜冒烟（stdio 与 HTTP MCP）；CI 配置 Linux/Windows 原生 `release`/`release-smoke` 矩阵与 Arch 容器打包/安装冒烟，并上传工件；`packaging/release/INSTALL.md` 记录安装、升级与恢复，本地验证结果与未验证项见 `docs/handbook/04-acceptance.md`。
- 当前限制（历史阶段 3.3 记录）：Windows 原生运行、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制与真实外部模型等未验证项以验收记录 `docs/handbook/04-acceptance.md` 为准（未执行前不标记为已验证）；专用 3D/Spine/Live2D 运行时加载、真实 TLS 终止代理与跨主机远程部署未验证，帧结构/播放语义合并没有桌面 UI（仅 CLI/API）。阶段 6.x 与阶段 7 的本地验收状态见文末“当前实现状态”与 `docs/handbook/04-acceptance.md`。

0.1.1 迭代已实现（应用版本 0.1.1，库 schema 仍为 v14）：

- 会话自助：data 通道 `session.open` 允许任意主体/适配器自动打开只读、无限制有效期会话；`ttl_seconds = 0` 与 `SessionInfo.never_expires` 支持无限制有效期；MCP 未设置 `SHIORI_SESSION_TOKEN` 时自动打开只读会话并按身份缓存到用户私有状态目录，失效/撤销后自动重开重试；HTTP 自动模式在 ready-file `token` 中交付 bearer。
- 桌面体验：默认窗口宽度 900；侧边栏底部移除重复标签描述；管理页与整理页 tab 使用清晰按钮样式；补齐 daisyUI 5 `.form-control` 兼容、卡片/网格 `min-width: 0`、表格横向滚动与表单/固定宽度窄屏适配；会话页说明自动只读会话、展示“永不过期”、支持“无限制”有效期并把手动签发折叠为可选。

0.2.0 桌面体验迭代已实现（应用版本 0.2.0，库 schema 仍为 v14，Core API v0.30、MCP v0.22、设计书 v0.19）：

- 桌面普通用户流程：`WelcomeView` 创建/打开/最近素材库并自动启动独立 Core（本地偏好保存在桌面端，不进入库）；主界面按 素材库/导入/智能体/待处理/设置 五视图组织，窗口默认 1120×720（最小 860×600）；切换素材库先停止当前 Core。
- 导入与连接：受控上传导入向导（拖拽或文件/文件夹、Rust 桥接管理员所有上传会话、自动帧结构检测、草稿预览与元数据确认）；连接 AI 向导（DSH/通用 MCP 预设，支持本地 stdio 与桌面托管的回环 HTTP 服务；stdio 配置使用素材库目录 `SHIORI_LIBRARY_DIR` 且不含令牌，HTTP 由桌面启动 `shiori-mcp http` 展示 URL 与只读会话 Bearer 令牌；可复制/另存或先预览再备份合并标准 `mcpServers` 配置）；MCP 可直接以库目录启动，按默认/显式运行时目录启动或复用独立 Core 并校验库身份（拒绝服务其他库、运行期间切库在自动会话模式返回 `library_mismatch`；自定义运行时需一致提供 `SHIORI_RUNTIME_DIR`，桌面向导按需写入）。
- 智能体与待办：按主体归并智能体卡片（本地档案、档位/有效期/删除或撤销；导出目录预授权已移除），手动令牌折叠为高级；待处理视图集中审批卡片（“批准并执行”/“批准，等待 AI 重试”）与失败/部分任务并显示侧边栏提醒徽标；回收站分页浏览与恢复；设置按 AI 与分析/导出与交付/数据与备份/规则/系统与诊断重组（导出与交付仅展示交付记录）。
- 直接导出：`export_assets`/`assets.export` 为只读能力，调用方直接指定库与运行时目录之外的绝对 `target_dir`（可选相对子目录），无需输出根登记或会话授权；Core 校验路径并保留清单、交付记录与原子发布。
- 桥接与测试：Rust 桥接提供 `library_open`/`library_create`、`import_upload_prepare`/`import_upload_abort`/`import_upload_cancel`、原生对话框、`desktop_preferences_get/save`、`desktop_info`、`mcp_config_preview`/`mcp_config_install`（仅接受文件选择器选中的配置路径）、`mcp_http_start`/`mcp_http_status`/`mcp_http_stop`/`mcp_http_stop_all`（仅回环 HTTP MCP 托管，随 Core 生命周期/智能体删除撤销停止）；测试 132 项前端（`pnpm --dir apps/desktop test`）与 46 项桌面 Rust（`cargo test -p shiori-desktop --locked`）。
- Core 补充：`admin.upload_session.create` 可选 `session_id`（admin 所有上传会话）、`admin.trash.list`、data 通道节流更新 `last_used_at`；当时 MCP 15 工具与档位 7/9/15（完整版阶段 5.1 起为 21 工具与 13/15/21）；输出根实体/会话输出范围与对应审批动作已移除。设计书 v0.19 §3.1/§3.3/§5.3/§6.3/§6.5/§7.5/§7.7/§8，MCP v0.22 §1/§8；新增只读直接导出与 MCP 库目录自动启动/复用 Core、库不匹配/资源读取拒绝/固定 token 跨库/自定义运行时测试（计数见下），验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#020-桌面体验迭代验收记录2026-12-22)。

阶段 4.1 已实现（连续选材与任务控制，库 schema v15，Core API v0.31、MCP v0.23、设计书 v0.20）：

- 会话候选集：`candidates.create/get/update/delete/list/preview/update_metadata` 与 `CandidateSetView`/候选状态（`valid`/`version_changed`/`trashed`/`missing`/`frame_missing`/`sequence_missing`/`unauthorized`），每所有者最多 16 集、容量 1–200、TTL 60–604800 秒，惰性过期清理与会话隔离（其他会话 `not_found`）；候选项捕获版本/修订/序列/帧并支持按捕获版本预览与经字段策略/审批/人工值保护/修订校验写回（`stale_version`/`stale_revision`）。
- 参考帧相似检索与能力查询：`assets.find_similar` 复用当前视觉索引、硬过滤、同源/近似副本选项、资产/帧粒度、编号预览与绑定游标；`session.capabilities`（data/admin）返回有效档位、允许方法（按档位过滤）、任务范围、候选集限额与支持类型/预览/大小上限，不含令牌。
- 任务取消与历史：`jobs.cancel` 区分排队取消、执行中协作取消、已取消幂等与终态（保留已发布输出摘要，返回 `published_outputs`）；任务创建/开始/重试/终态/取消请求与完成写入只追加 `job_history`，`jobs.get` 返回 `history`、`cancel_requested_at` 与 `cancel_reason`；分析批次取消阻止未启动单元派发并允许在途调用正常结算；data 会话仅可取消自己任务（可见非自有 `out_of_scope`/`job_not_owned`，不可见统一 `not_found`）。
- MCP 与 CLI：MCP 工具面 19 个（11/13/19 档位），新增只读 `find_similar`、`manage_candidates`（六动作严格校验与预览图块）、`cancel_job`、`get_capabilities`（`visible_tools`），并为 `get_assets`/`get_previews`/`update_metadata` 增加候选引用模式（旧调用兼容）；stdio 与回环 HTTP 行为一致，工具矩阵与 `tools/list_changed` 覆盖 11/13/19；CLI 增加 `capabilities`、`candidate create/get/update/delete/list/preview/write-metadata`、`find-similar` 与 `job cancel`；桌面管理通道白名单与薄 API 包装同步（`apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs`、`api.ts` 及 `methods.test.ts`），不做大型 UI 改动。
- 文档与测试：MCP 契约 v0.23 §3.16–§3.19 与候选参数、`scripts/check-versions.mjs` 工具面 19/11/13/19、发布/冒烟脚本工具面同步；新增 `crates/shiori-mcp/tests/phase4_1.rs` 与 `crates/shiori-cli/tests/phase4_1.rs`，Core `crates/shiori-core/tests/phase4_1.rs` 覆盖迁移、候选集、相似检索、能力与任务取消/历史；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-41-实测验收记录2026-12-23)。

阶段 4.2 已实现（模型切换与索引代次 Core/API/契约/CLI，库 schema v16，Core API v0.32、设计书 v0.21、MCP 文档引用 v0.23；阶段 4.2 交付时 MCP 工具面保持 19 个，阶段 4.3 起为 20 个）：

- 迁移与存储（schema v16）：`analysis_providers` 增加 `deployment`/`local_capabilities_json`/`shared_image_text_space`；`analysis_units` 增加 `provider_pinned`；`analysis_usage`/`analysis_outbound_log` 增加 `external`；重建分析单元唯一索引纳入提供方身份与固定标记；新增 `analysis_index_heads`（活跃/上一代目标、代次、空间、切换任务）；备份校验/恢复覆盖 v16 新表与列。
- 部署局部性：provider 部署类型与任务局部性校验；本地任务免外调授权但仍受启用/窗口/预算/并发/提供方就绪约束，用量与出域日志 `external = 0`、外部调用计数为零；混合部署按任务划分；`shared_image_text_space` 仅登记空间标识与能力（不实现跨模态向量互相复用）。
- 索引代次与切换：`admin.analysis.capabilities`、`admin.analysis.switch.preview/submit/activate/rollback`、`admin.analysis.index.status`、`admin.analysis.index.compare`；确定性 `space_id`；固定目标单元与任务身份隔离；激活/回滚推进代次并保留旧空间数据；提供方身份变更同步索引头；检索/相似检索按活跃索引头空间加载向量并报告可选 `text_head_generation`/`visual_head_generation`/`text_space_id`/`visual_space_id`；查询向量/重排摘要含空间与代次；本地/外部用量标记与 `admin.analysis.usage` 汇总。
- 调度与中断：固定单元独立解析目标提供方、`provider_changed` 隔离、`retry_failed` 支持取消跳过单元、取消排队/执行中固定单元、重启恢复与旧索引头查询降级；冻结样本比较指标/差值/计费/审计且不切换索引头。
- CLI 与验收：`shiori analysis provider set` 支持 `--deployment external|local|hybrid`（默认 external）、可重复/逗号分隔 `--local-capability` 与 `--shared-image-text-space`；新增 `shiori analysis capabilities`、`analysis switch preview/submit/activate/rollback` 与 `analysis index status/compare` 命令（JSON/文本输出、稳定 snake_case、非零错误退出）；新增 `crates/shiori-cli/tests/phase4_2.rs`（4 项，覆盖提供方部署校验与能力局部性、切换预演/提交/幂等/激活/回滚与两代覆盖/费用、取消批次与在途结果、冻结样本比较/计费/不切头与错误路径）。
- 测试与文档：新增 `crates/shiori-core/tests/phase4_2.rs`（18 项，覆盖能力/局部性/用量、切换预演/提交/激活/回滚与空间隔离、定时窗口中途切换、中断恢复与身份变化/超时/HTTP 失败、取消、冻结样本比较、提供方身份同步及独立审查缺陷回归）；workspace 410 项测试通过，版本检查 37 项；同步设计书 v0.21、实现计划 v0.23、Core API v0.32 与 MCP 文档引用 v0.23；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-42-实测验收记录2026-12-23)；桌面端新方法桥接与 UI 未同步（本轮以 CLI/Core 为准）。

阶段 4.3 已实现（权利事实与独立读取访问控制，库 schema v17，Core API v0.33、MCP v0.25、设计书 v0.22、实现计划 v0.24）：

- 权利事实：每资产 7 个权利字段（`source_credential`/`license_scope`/`valid_from`/`valid_until`/`responsible_party`/`review_status`/`note`）显式已知/未知；`assets.rights.get` 数据只读、`admin.rights.get/revise/backfill/revert` 管理写入（修订前置、幂等、只追加历史与来源、仅补未知补录/预演/原子回滚、按历史回退、时间规范化与派生状态）；v17 迁移为既有资产种子权利与历史，新资产统一写入。
- 独立访问控制：`admin.access.rule.get/list/set/delete` 按主体绑定 allow/deny 与资源（`all`/`asset_ids`/`placement_prefix`）、固定字段域、集合范围；无规则主体保持全库读取，有规则默认拒绝、`allow` 并集、`deny` 优先，规则变更递增访问/索引代次并使游标失效；检索/相似/详情/历史/预览与缓存/内容/集合/覆盖率/事件/任务/交付/导出/写边界按规则裁剪或拒绝。
- MCP 与 CLI：MCP 工具面 19→20（12/14/20 档位），新增只读 `get_rights`（`RightsView` + 紧凑文本摘要、字段过滤/历史、隐藏资产 `not_found`、不可读字段 `out_of_scope`、非法字段 schema 拒绝且不泄露不可读字段）；`search_assets` 过滤与 `list_facets` 显式字段支持权利字段，stdio 与回环 HTTP 一致；CLI 新增 `rights get/revise/backfill/revert` 与 `access-rule list/get/set/delete`（`--json`、幂等键、稳定错误退出），`search --filters` 透传权利过滤。
- 桌面端与文档测试：桌面仅同步 `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs` ALLOWED_METHODS、`api.ts` 薄包装与 `methods.test.ts`（未新增权利/访问控制 UI）；`scripts/check-versions.mjs`、`package-release.mjs`、`release-smoke.mjs` 工具面更新为 20/12/14/20；新增 Core `phase4_3` 10 项（0.3.0 复验扩充至 19 项）、CLI `phase4_3` 2 项、MCP `phase4_3` 3 项测试（workspace 425 项、版本检查 37 项、前端 134 项通过）；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-43-实测验收记录2026-12-23)。

阶段 5.1 已实现（格式适配与内容定位，库 schema v18，Core API v0.34、MCP v0.27、设计书 v0.23、实现计划 v0.25）：

- Core/API/存储：`asset_classes` 注册表与扩展类别（`document`/`timed_media`/`model`/`bundle`/`opaque`）、文件包角色（`manifest`/`subtitle`/`model`/`material`/`animation`/`motion`/`expression`）与 `relative_path`、`FrameStructureMode::None`、`content_profiles`/`content_units` 派生与懒重建、`search_documents.content_json`；Aseprite/TexturePacker/LibGDX/Spine 图集、Godot/Unity 描述、文本/Markdown/CSV/TSV/SRT/WebVTT/ASS/HTML/SVG/PDF/ZIP/opaque 解析管线与逐项失败隔离，PDF/ZIP 外部工具经探测/受控执行并在缺失时以 `tool_missing` 降级；源包导出 `shiori-export-package` v1、非帧 `save_as`/frames 导出拒绝、v18 备份校验与恢复清空懒重建、索引重建内容修复；`content.formats/inspect/units/read_unit/preview` 查询、搜索 `content_locations` 与 `format_id`/`format_subtype` 过滤/facet。
- MCP（工具面 20→21）：新增只读 `inspect_content`（`formats`/`inspect`/`units`/`read_unit`/`preview` 按动作严格校验并映射 `content.*`，返回对应 Core DTO 与格式/解析状态/工具版本/定位符/截断摘要；HTML/SVG 不泄露脚本/主动内容；隐藏资产/版本/单元返回通用 `not_found`）；`search_assets` 过滤支持 `format_id`/`format_subtype`（`asset_class` 扩展新类别、`frame_structure_mode` 增加 `none`）并透传 `content_locations` 与文本定位提示；`list_facets` 显式支持格式字段；`read_content` 支持非图片文档与新增文件角色；非帧 `get_previews` 保持稳定 `unsupported_type`（`details.preview_method = "content.preview"`）且不伪造预览；档位可见 13/15/21，stdio/HTTP 工具列表一致。
- CLI 与桌面端：新增 `shiori content formats/inspect/units/read-unit/preview` 命令（`--json` 输出 Core DTO 原样字段、文本稳定且不泄露主动内容/脚本/内部路径）；导入 manifest/plan/commit 支持文本、表格、字幕、HTML/SVG 等非 PNG 文件包；桌面仅同步 `methods.ts`、`src-tauri/src/lib.rs` ALLOWED_METHODS、`api.ts` 薄包装与 `methods.test.ts`（未新增内容格式 UI）。`scripts/check-versions.mjs`、`package-release.mjs`、`release-smoke.mjs` 工具面更新为 21/13/15/21。
- 测试与验收：新增 Core `phase5_1` 11 项（0.3.0 复验扩充至 12 项）、CLI `phase5_1` 2 项、MCP `phase5_1` 3 项；workspace 453 项、版本检查 37 项、前端 135 项与构建、桌面 Rust 46 项通过；格式矩阵/各格式族正常、缺件、换版、损坏与工具缺失证据见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-51-实测验收记录2026-12-23)。

阶段 5.2 已实现（时间媒体与采样交付/检索/字幕/转写/试听，库 schema v20，Core API v0.36、MCP v0.30、设计书 v0.26、实现计划 v0.27）：

- Core/API/存储（5.2A+5.2B，schema v19→v20）：`timed_media` 容器注册与原始文件包导入、受控 `ffprobe`/`ffmpeg` 探测与版本缓存、`timed_tracks`/`media_frames`/`media_checkpoints`/`media_index_state`、共享有理采样计划与显示区间帧映射、`previews.timed` 定时预览、`assets.export` `timed_frames`（`shiori-export-timed` v1）、`assets.save_as` `scope = "timed"` 序列帧交付、`media_index` 检查点长任务（侧载/内嵌字幕、故事板帧/OCR/视觉采样、音频波形、取消/重启续跑/`force`/工具缺失降级）、`transcription` 分析任务（30 秒音频分块 WAV、provider 局部性/预算/覆盖率/严格校验）、`content.audition` 试听、`assets.search` `timed_match(s)` 与时间 `content_locations`、`assets.find_similar` 时间参考/媒体帧命中、`admin.media_index.submit` 与备份 v20 校验/恢复清空懒重建。
- MCP：工具面保持 21（只读 13、`metadata_write` 15、`full_content_write` 21，stdio 与回环 HTTP 一致）；`inspect_content` 增加 `action = "audition"`（映射 `content.audition`，音频 base64 仅在 `structuredContent.data_base64`、文本不回显大对象），`inspect`/`units`/`preview` 展示轨道、`timed_index`、时间线与时间定位；`get_previews` 支持可选 `timed` 与 `kind = filmstrip|contact_sheet`（映射 `previews.timed` + `previews.read`，拒绝候选/序列/帧键混用与非法 kind）；`export_assets` 支持 `spec.mode = "timed_frames"` 与 `spec.timed`；`find_similar` 参考支持 `track_id`/`time_ms` 并展示参考时间与 `timed_match(s)`；`search_assets` 文本展示 `timed_match(s)` 与带轨道/时间的 `content_locations`（无新过滤字段/facet）；`get_job` 展示 `media_index` 阶段/检查点摘要。新增 `crates/shiori-mcp/tests/phase5_2.rs`（3 项）。
- CLI 与桌面端：新增 `shiori content audition`（元数据/`--output` WAV/`--json`）、`shiori preview timed`（有理采样率/`playback_fps` 提示/`--kind`/`--output` PNG/`--json`）、`shiori media index submit`（`--force`/`--wait`）；`content inspect/units/preview`、`search`、`find-similar`、`job list/get` 展示轨道、时间定位与媒体索引结果；`analysis` 支持 `transcription`（provider/policy/preview/submit/coverage/usage；`switch`/`index compare` 对 `transcription` 输出稳定错误）；`export create --spec` 与 `asset save-as --selection` 透传 timed 规格。桌面仅同步 `previews.timed`、`content.audition`、`admin.media_index.submit` 到 `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs` ALLOWED_METHODS、`api.ts` 薄包装与 `methods.test.ts`（未新增时间媒体 UI）。新增 `crates/shiori-cli/tests/phase5_2.rs`（2 项）。
- 测试与文档：workspace 494 项测试、前端 136 项与构建、桌面 Rust 46 项、版本检查 37 项与工具面 21/13/15/21、`fmt`/`clippy` 通过；MCP/CLI 条件 FFmpeg 测试在工具缺失时输出 `SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable` 并跳过，`SHIORI_REQUIRE_FFMPEG_TESTS=1` 时缺失失败，另覆盖空 `PATH` `tool_missing` 路径；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-52-实测验收记录2026-12-24)；未验证项（真实外部模型、Windows/Arch/CI、真实内嵌字幕/旋转/SAR/VFR 容器样本、时间媒体 UI）以验收记录为准。

阶段 5.3 已实现（模型与骨骼动画适配与验收，库 schema v21，Core API v0.38、MCP v0.31、设计书 v0.28、实现计划 v0.28）：

- Core/API/存储：`asset_classes.model` 更新为 `supported`；登记 `gltf_json`/`glb`/`obj`/`spine_skeleton`/`live2d_model3` 与独立二进制包报告格式 `spine_skel`/`moc3`/`fbx`/`blend`；模型文件包解析/依赖闭合/集中预算与 `model_*`/`spine_*`/`live2d_*` 内容单元和稳定定位符；内置确定性渲染器 `shiori-model-raster@1`/`shiori-spine-collage@1`/`shiori-live2d-sheet@1` 与 `shiori-texture-thumb@1` 降级；`previews.model` 选择器/缓存/重建/禁用与失败降级、`content.preview kind=model`/`content.inspect` 模型摘要；搜索 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group` 过滤与显式 facet、模型 `content_locations`；换版/历史/导出复验/备份恢复懒重建/索引重建/ACL；备份 v21 校验与恢复。
- MCP（工具面保持 21 个与档位 13/15/21，不新增工具）：`get_previews` 增加模型模式（`kind = "model"` 或 `model` 选择器，与 `timed`/候选/序列/帧键互斥；映射 `previews.model` + `previews.read`，返回 `PreviewManifest.model`、PNG 与资源链接，文本展示 family/渲染器/主渲染器/fallback/规范化 selector/警告）；`inspect_content` 扩展 `formats` 渲染器能力、`inspect` 模型摘要与 `render_state`、`units` 按模型 kind 过滤、`preview` 的 `kind = "model"`/`selector`（返回摘要与 `previews[]` 引用、不内嵌图片）；`search_assets` 过滤 schema 与文本输出支持六个模型字段；`list_facets` 显式字段支持六个模型 facet（默认 12 项不变）；禁用渲染器时存在贴图返回 `shiori-texture-thumb` 降级清单、无贴图返回 `unsupported_type`/`renderer_unavailable`；新增 `crates/shiori-mcp/tests/phase5_3.rs`（3 项）。
- CLI 与桌面端：新增 `shiori preview model`（`--view`/`--skin`/`--animation`/`--expression`/`--time-ms`/`--background`/`--width`/`--height`/`--columns`/`--output`/`--json`）与 `content preview --kind model`（`--selector` 或平铺 `--skin/--animation/--expression/--view/--time-ms` 等）；`content formats/inspect/preview` 文本展示渲染器/模型摘要/`render_state`/材质/动作/皮肤/表情/贴图/依赖/预览引用；`search --filters` 透传模型字段并在卡片文本显示 `asset_class` 与模型 `content_locations`；`content units --kind` 支持模型单元；导出包 roundtrip 复导入核对哈希与预览字节。桌面仅同步 `previews.model` 到 `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs` ALLOWED_METHODS、`api.ts` 薄包装与 `methods.test.ts`（未新增模型 UI）。新增 `crates/shiori-cli/tests/phase5_3.rs`（2 项）。
- 测试与文档：新增 Core `phase5_3` 21 项、CLI `phase5_3` 2 项、MCP `phase5_3` 3 项；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-53-实测验收记录2026-12-24)；未验证项（专用模型运行时加载、真实外部模型、Windows/Arch/CI、模型视觉向量与模型 UI 手工走查）以验收记录为准。`docs/contracts/mcp.md` v0.31、`docs/IMPLEMENTATION.md` v0.28、`README.md`、`packaging/release/INSTALL.md` 与 `docs/handbook/03-full.md` 已同步模型能力与工具面 21/13/15/21。

阶段 6.1 已实现（多库协调与跨库移动，库 schema v22，Core API v0.39、设计书 v0.29、实现计划 v0.29）：

- Core/存储：新增 `transfer_receipts` 权威/审计回执表（export/import、peer library、asset、版本/修订/摘要、state `exported`/`imported`/`finalized`、detail/时间戳，主键 `(transfer_id, direction)`），备份 v22 校验表/列/行完整性并保留回执、恢复不随派生清理；仅 admin 的 `admin.transfer.preflight/export/import/finalize/status`；自包含包 `transfer.json`（schema_version=1）与 `blobs/<sha256>`、路径安全与原子发布、`package_digest` 绑定清单与 Blob、完整清单/版本/帧结构/权利校验与防篡改、幂等重放/异参冲突/`asset_id_exists`/`placement_conflict`/`placement_override`/`source_changed`、目标先接收校验后源移入回收站并保留版本/Blob/恢复、两端事件与审计。
- 协调器：新增 `crates/shiori-hub`（状态目录 `--hub-dir`/`SHIORI_HUB_DIR`、原子 JSON 状态、库注册/探测/离线、别名与库 ID 解析、默认 AI 主体可配置与会话）；跨库检索按库排名 RRF `weight/(60+rank)`（不比较原始分数、标注 `mixed_model_spaces`）、`assets.get` 文件引用内容指纹去重（`duplicate_sources`/`shared_version_id`）、绑定查询/过滤/limit/库集合/主体/各库 `index_generation` 的游标（冲突 `index_generation_changed`/`library_offline`）、离线覆盖与全部离线空结果、路由读取 `assets.get`/`previews.get`/`previews.read`/`content.read`/`content.inspect` 返回库归属；`plan`/`commit`（`--stop-after export|import|finalize`）/`resume`（单条或 `--all`，校对 Core 回执处理状态未保存/步骤间中断）/`status`/`list` 与 hub 审计。
- CLI/桌面/MCP：新增 `shiori hub library add/list/remove/probe`、`hub search`、`hub asset get`、`hub preview get/read`、`hub content read/inspect`、`hub transfer plan/commit/status/resume/list`（全局 `--hub-dir`/`--json`）；桌面同步 `admin.transfer.*` 到 `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs` ALLOWED_METHODS、`api.ts` 薄包装与 `methods.test.ts`，并新增只读“素材库 > 多库”视图（经 `hub_libraries`/`hub_search` Tauri 命令读取 Hub 状态目录、展示已注册库在线/离线/身份与 schema、执行跨库检索并标注来源库/重复来源/覆盖说明；不提供 Hub 目录选择、库注册或跨库移动 UI）；MCP 工具面保持 21 与档位 13/15/21（MCP 为单库绑定，不新增多库工具；多库经 `shiori-hub`/CLI/桌面只读视图提供）。
- 验收与修复：仅 `--hub-dir`/`SHIORI_HUB_DIR` 状态目录与 `--json` 输出经测试；跨库内容指纹按设计包含 FileRef `(role, ordinal, blob_sha256, size_bytes)`（忽略文件名/相对路径）；export 回执 detail 记录 `exported_at`，缺失包按回执重建时保留原时间戳与摘要（验收中修复并加 CLI 回归断言）；传输包篡改/缺包重建、位置冲突与覆盖、`source_changed`、源移入回收站后恢复与 Blob 可读均经真实双 Core 验证。
- 测试：Core `phase6_1` 5 项（复验时 9 项）、Hub 单元测试 4 项（复验时 11 项）、CLI `phase6_1` 4 项（复验时 10 项）（真实双 Core：库探测/离线覆盖/跨库去重与共享版本/分页与索引代次冲突/路由读取/transfer plan/三种中断与 resume/状态未保存/幂等/包校验失败与按回执重建/placement 冲突与覆盖/source_changed/源恢复/两端与 hub 审计）；桌面 Rust 48 项（新增 2 项 Hub 状态/错误映射）、前端 142 项（新增 4 项 Hub 展示辅助）；既有迁移/备份测试断言更新至 v22；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-61-实测验收记录2026-12-24)。

阶段 6.2A 已实现并经审查修复（远程部署、多租户范围与主机接管/恢复，库 schema 保持 v22 无迁移，交付时 Core API v0.43、MCP v0.34 工具面保持 21/13/15/21、设计书 v0.34、实现计划 v0.32）：

- 租户归属与 Core 传输：`settings.tenant_id` 与仅 admin 的 `admin.tenant.get`/`admin.tenant.set`（`[A-Za-z0-9._-]{1,64}`、幂等、同值不重复审计/事件、`tenant.changed` 事件）、`admin.tenant.ensure`（事务内原子绑定、相同幂等成功、不同 `conflict`/`tenant_mismatch`）与 `admin.tenant.stats`；`admin.server.info` 增加可选 `tenant_id?`/`data_listen?`/`admin_listen?`；备份/恢复保留设置与审计/事件历史。`shiori-core` 支持 `--data-listen`/`--admin-listen`（字面量 IP:PORT、端口 0 实际地址写入运行时 `data.tcp`/`admin.tcp` 私有描述符、关闭清理）、复用 NDJSON/限额/鉴权/并发/关闭语义；TCP 连接上限/空闲与写超时/排空关闭；TCP data 通道禁止匿名 `session.open`（`tcp_bootstrap_disabled`），Hub 经 admin 签发委托会话；默认仅环回，非环回须 `SHIORI_ALLOW_REMOTE_BIND=1`（否则启动失败退出码 5）；Core 不内置 TLS。`shiori-api` 增加 `connect_data_tcp`/`connect_admin_tcp`/`connect_data_tcp_public`、`connect_admin_with_token` 与描述符读取辅助；`shiori core start/restart/upgrade` 透传/保留监听地址，原监听非环回时显式传递 `SHIORI_ALLOW_REMOTE_BIND=1`。
- Hub 租户与远程协调：`hub.json` 库/传输/审计带 `tenant_id`（旧状态补 `default`）、`tenant_quotas`（`max_libraries > 0`、`max_transfer_bytes >= 0`）、跨进程锁/原子状态兼容；CLI 全局 `--tenant` 与 `hub tenant list|get|set-quota`；全部库/检索/路由/转移/失败接管命令按租户过滤与校验，跨租户引用返回 `out_of_scope`/`not_found`，`library add` 通过 `admin.tenant.ensure` 原子绑定或拒绝（`tenant_mismatch`），跨租户全局重复库 ID/路径/端点拒绝，状态写入锁内复核配额（`quota_exceeded`）；库注册支持 `--data-address`/`--admin-address`/`--admin-token-env`/`--admin-token-file`（互斥，默认描述符 + 运行时 `admin.token`），令牌文件绝对化，令牌值不写入状态/日志/错误/JSON；每次操作复核 Core 库标识/路径/租户，`library add` 校验 data 会话实例身份；Hub 非环回直连需 `SHIORI_ALLOW_REMOTE_HUB_CONNECT=1`。
- 主机接管：`shiori hub library failover` 写权释放必须可验证（在线旧 Core 先校验身份再 `admin.shutdown`，等待明确 `connection_refused`/`endpoint_missing` 且本地 `core.lock` 可独占取得；超时/不可达/目录缺失/锁未释放返回 `write_ownership_unverified`，旧端点关闭但锁仍持有 `old_core_still_online`）；验证新 Core 在线、库标识/租户/schema 兼容、路径与 data 会话实例身份；原子更新注册并写 `library.failover` 审计（含 tenant 与 RFC3339 时间）；失败不改注册。单租户备份恢复到新路径后可由新实例接管，其他租户读写/查询持续可用，恢复审计/事件序号连续。
- 桌面/MCP/文档/测试：桌面同步 `admin.tenant.get/set/ensure` 到 `methods.ts`、`src-tauri/src/lib.rs` ALLOWED_METHODS、`api.ts` 薄包装与 `methods.test.ts`（未新增租户 UI）；MCP 工具面保持 21/13/15/21；Core `phase6_2a` 5 项、CLI `phase6_2` 测试（真实多 Core + TCP + 临时 Hub，含租户隔离/配额/令牌不泄露/全局重复拒绝/并发绑定与改绑阻断/接管失败与成功/单租户恢复/写权证明/令牌文件绝对化/data 实例校验/缺失大小重算与配额）；真实 TLS 代理、跨主机网络、Windows/Arch/CI 实跑未验证。

阶段 6.2B 已实现并经审查修复与适配验收（独立只读检索服务 Core/API、`shiori-search`、CLI 与桌面只读状态，库 schema 保持 v22 无迁移，Core API v0.43、设计书 v0.34、实现计划 v0.32，MCP 工具面保持 21/13/15/21）：

- 快照与服务二进制：`crates/shiori-core/src/search/search_service.rs`（纯快照格式/协议/评分/服务端）与 `src/bin/shiori-search.rs`；快照 `<library>/derived/search_service/snapshot.json` schema v2（`library_id`/`index_generation`/`generated_at`/活跃当前版本派生文本文档按字段分段并含 `ocr_content`，写前文档/字节上限，不含权限/令牌/Blob，私有目录 0700、文件 0600、原子写）；`shiori-search --snapshot PATH --listen IP:PORT [--ready-file FILE] [--shutdown-on-stdin-eof]` 仅字面量环回、端口 0 ready-file 单行 `IP:PORT`、单行 NDJSON 单请求单响应、精确候选 `(asset_id, version_id)` 范围/字段掩码与库标识/代次校验、Core 因子/短语/别名与字面文件名一致的确定性评分/排序、请求级总 deadline/写超时/超时错误/并发槽位回收、稳定错误、解析归一化缓存按指纹前后比对锁外交换，不打开数据库/Blob。
- Core 配置与检索整合：`settings.search_service` 默认关闭；仅 admin 的 `admin.search_service.get`（配置+快照状态）与 `set`（回环 endpoint 校验、`SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1` 显式非环回开关、幂等、审计/`search_service.changed`）与 `sync`（锁外重建原子快照/上限检查/当前非环回开关复核、审计/幂等）；`assets.search` 服务关闭行为不变，启用且有查询词时发送 Core 因子词法单元、字面文件名与逐候选可读字段掩码，自动核对/重建快照（stale/unavailable 重试一次，离线不重建）、严格校验响应字段/`matched_terms`/计数/`truncated` 与本地复核一致性，截断或任一复核不一致/被丢弃回退进程内词法路径并记录稳定 `search_service_fallback: <reason>`（含 `truncated`/`review_mismatch`/`endpoint_not_allowed`）与可选 `retrieval.search_service`；快照指纹/SHA/代次缓存减少重复读取/SHA；备份恢复/索引重建/删除损坏快照按需重建。
- CLI/桌面/文档与测试：CLI 新增 `shiori search-service get|set|sync`（`--enabled true|false`、`--endpoint`、`--idempotency-key`，`get`/`sync` 支持 `--json`，稳定输出 generation/document_count/hash，错误非零且不泄露内容/路径），`core start/restart/upgrade` 帮助/输出补充监听与远程开关；桌面白名单/薄包装同步 `admin.search_service.get/set/sync`（及 `admin.tenant.ensure`），`StatusView`“系统与诊断”新增只读搜索服务配置/快照状态卡片；同步设计书 v0.34 §16.7/§3.1/§1.4、Core API v0.43 §4/§8.14/§8.68 与 MCP v0.34 文头引用；`shiori-search` 纳入发布归档、Arch 包、安装说明与冒烟（debug 工件打包/校验/冒烟本地通过）；Core `phase6_2b` 8 项测试与 `search_service` 单元 11 项、CLI `phase6_2` 12 项测试；真实跨主机/TLS 代理/Windows/Arch/CI/真实外部模型与 release profile 工件未验证；阶段 6.3 见下；阶段 7 已实现并完成本地自动验收（见 `docs/handbook/04-acceptance.md#阶段-7-联合验收记录2026-12-24`）。

阶段 6.3 已实现并完成适配验收（实时协作与冲突处理，库 schema v23，Core API v0.44、MCP v0.35 工具面保持 21/13/15/21、设计书 v0.35、实现计划 v0.33）：

- Core/API：`events.watch`（data/admin 只读长轮询，`after_seq`/`limit`/`timeout_ms`，结果含 `events`/`next_seq`/`latest_seq`/`oldest_available_seq`/`has_more`/`gap`/`stream_epoch`/`timed_out`；进程内通知唤醒且等待不持锁，超时/关闭/会话撤销/访问代次变化安全返回，隐藏事件推进游标且无幽灵页）；协作事件 `data.actor` 含 `principal_kind`/`principal_id`/`session_id`/`adapter`（不含令牌），元数据事件保留 `changed_fields`/`metadata_revision`/`previous_revision` 与合并决定；`assets.merge_metadata`（`metadata_write`；基线修订历史重建、local/current 逐字段比较与冲突收集、`choices` 的 `local`/`current`/`manual` 及人工值类型/标签归一化校验、未解决 `needs_resolution` 不写权威/审计/事件/决定/幂等、字段策略与人工值保护/ACL、`dry_run`、幂等重放按访问裁剪或 `not_found`、同事务 `conflict_decisions`/审计/事件 `asset.metadata_merged`/outbox/修订）；`assets.merge_frame_structure`（`full_content_write`；历史基线/当前版本校验与 `stale_version` 附摘要、结构规范化与差异、结构更新新版本与不可变历史/检索当前版本语义、`dry_run`/幂等/决定记录/审计与 `asset.frame_structure_merged` 事件）；仅 admin 的 `admin.conflict_decisions.list`（过滤与 `(created_at DESC, decision_id DESC)` 游标分页）；schema v23 迁移、备份校验与恢复递增 `event_stream_epoch`。
- CLI/桌面/MCP：CLI 新增 `events watch --after-seq/--limit/--timeout-ms/--follow`、`asset merge-metadata`（`choices` 文件/内联 JSON；`needs_resolution` 退出码约定为 0 并文档说明，错误非零且不泄露元数据正文）、`asset merge-frame-structure`（`stale_version` 非零）与 `conflict-decisions list`；桌面白名单/薄包装同步 `events.watch`/`assets.merge_metadata`/`assets.merge_frame_structure`/`admin.conflict_decisions.list`，`stores/events.ts` 改为 `events.watch` 长轮询（重连同游标重试、按 seq 去重、gap/epoch 失效全部视图域），`MetadataEditor.vue` 在 `stale_revision` 时提供 base/local/current 差异与 local/current/manual JSON 选择的三方合并面板（dry_run 预演、正式合并与幂等键，保留未提交草稿）；帧结构合并 UI 未实现（现有桌面资产编辑无帧结构入口），由 CLI/API 提供；MCP 工具面保持 21 与档位 13/15/21，不新增工具（AI 继续用 `update_metadata`/`set_frame_structure` 接收 `stale_revision`/`stale_version`）。
- 测试与文档：Core `phase6_3` 9 项（含复审补充的 4 项 ACL/事件/验证顺序用例）、CLI `phase6_3` 5 项（真实 Core/CLI 子进程/数据会话/ACL：事件立即/超时/唤醒/actor/游标与参数校验；元数据冲突/choices 文件/current/manual/dry_run/幂等/stale/ACL/输出不泄露；帧结构 dry_run/新版本/stale/历史基线/no_changes/决定；决定列表分页/过滤/非法游标与 kind；帮助与用法错误）；前端 157 项（新增 eventCursor 5、metadataMerge 5、events store 1 与 6.3 白名单用例）与构建、桌面 Rust 48 项、MCP 64 项回归；验收记录见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-63-实测验收记录2026-12-24)；真实多进程桌面 UI 手工走查、Windows/Arch/CI 实跑仍未验证；阶段 7 已实现并完成本地自动验收。

阶段 7 已实现并完成本地自动验收（2026-12-24，库 schema 保持 v23）：`crates/shiori-core/tests/phase7.rs` 5 项覆盖 MVP schema v4 与 v1 schema v14 历史样本库升级到 v23（迁移前备份/单事务/失败回滚/未来 schema 退出码 4、旧任务与旧资产复跑、新表/权利种子/访问控制/候选集/相似检索/内容/帧合并/转移/备份）以及空环境/升级环境联合工作流（双库+真实 Hub+两租户、rights/ACL、AI 检索/`find_similar`/候选集/时间媒体/转写/试听、人类确认/帧结构合并、模型/Spine/glTF 选定、Hub 跨库移动中断恢复、frames/timed_frames/source_files 导出与清单哈希、并行租户隔离、模型切换/回滚、Core kill/restart 任务恢复、`events.watch` 断线重连/epoch/审计、备份恢复到新路径/历史帧与媒体重定位/旧会话撤销、Hub failover）；FFmpeg 缺失时条件跳过并已手动验证空 PATH 跳过路径。记录、全量计数（阶段 7 签收 608 项；0.3.0 复验 workspace 610 项、前端 157 项、桌面 Rust 48 项、版本检查 38 项）与未验证项见 [docs/handbook/04-acceptance.md](docs/handbook/04-acceptance.md#阶段-7-联合验收记录2026-12-24) 与[设计覆盖表](docs/handbook/04-acceptance.md#设计覆盖表)。完整版 release profile 发布工件尚未重建；Windows 原生、Arch 实机、CI 实跑、真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实跨主机/TLS 终止代理、发布版桌面二进制与原生 GUI 手工走查仍未验证，未执行前不标记为已验证。

## Git 约定

- 默认分支为 `main`；开始修改前，除非用户另有要求，否则从 `main` 新建主题分支后再修改内容。
- 改动前确认 `git status`，不覆盖用户未提交的改动；不自动 push、不改写历史。
- 按逻辑单元提交，提交信息说明改了什么、为什么。不要混入无关格式改动。
- 不提交构建产物、`.scratch/`、真实资产库、凭证或本机配置。
- 改动完成后用简短表格列出修改的文件、验证命令和结果。
