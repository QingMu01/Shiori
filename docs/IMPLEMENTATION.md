# Shiori 实现与交付计划

| 项目 | 内容 |
|---|---|
| 版本 | v0.27 |
| 日期 | 2026-12-24 |
| 状态 | 从工程骨架到完整交付的实施计划 |
| 设计依据 | [设计书](./DESIGN.md) v0.26 |

当前已完成阶段 0.1–1.2（MVP 试用版）、阶段 1.3（v1 单机版第一阶段：帧模式、模型分析调度/预算/覆盖率、画面文字 OCR、长序列语义分段与混合检索）、阶段 2（元数据写工具、字段策略、复核与回退、集合、标签晋升、审计读取、任务列表与桌面监督界面）、阶段 3.1（内容与生命周期：受控上传会话、导入预演/切分确认、帧结构检测与新版、替换内容、位置移动、删除/恢复、历史版本恢复、可调整回收站保留与提前清除、GC；6 个 MCP 内容工具、CLI 内容命令与桌面导入/切分界面）、阶段 3.2（交付与运维：受控导出/原子发布/交付记录、另存为新资产、人工审批、备份校验与恢复、索引重建、任务诊断、Core 重启/升级与桌面管理界面）与阶段 3.3（单机发布：MCP 鉴权回环 HTTP、版本对齐/发布打包/冒烟脚本、CI 发布工件与安装说明，桌面端可受控启动/停止/重启独立 Core）；0.1.1 迭代加入会话自助只读注册（任意主体/适配器）、无限制有效期、MCP 无令牌自动会话与桌面布局修复；0.2.0 桌面体验迭代（应用版本 0.2.0）重做普通用户桌面流程：首次使用创建/打开/最近素材库与本地偏好、素材库/导入/智能体/待处理/设置五视图、拖拽或文件/文件夹经受控上传会话的导入向导、DSH 与通用 MCP 客户端连接配置（stdio 或桌面托管的回环 HTTP；备份并合并 `mcpServers`）、按主体分组的智能体卡片与权限、待处理审批/任务卡片与提醒徽标、回收站浏览与恢复、设置重分组与 Rust 原生对话框；MCP 适配器支持以素材库目录（`SHIORI_LIBRARY_DIR`/`--library`）启动，按默认/显式运行时目录核对库身份并在 Core 未运行时启动或复用独立 Core（stdio 与 HTTP 均可；桌面生成的 stdio 配置在默认运行时只包含素材库目录与主体 ID，Core 使用自定义运行时则附带相同 `SHIORI_RUNTIME_DIR`；工具与资源读取前均核验库身份）；Core 同步补充管理员所有上传会话、`admin.trash.list` 与节流 `last_used_at`；导出改为只读直接交付能力：`assets.export`/`export_assets` 由调用方直接指定库与运行时目录之外的绝对目标目录，取消输出根登记/会话输出范围与对应审批，桌面端移除导出目录管理并仅保留交付记录视图（库 schema 仍为 v14、15 个 MCP 工具与档位 7/9/15）。阶段 4.1 已实现（库 schema v15、Core API v0.31、MCP v0.23）：会话候选集、参考帧相似检索、能力查询与任务取消/历史；MCP 工具面扩展为 19 个（11/13/19 档位可见，新增 `find_similar`、`manage_candidates`、`cancel_job`、`get_capabilities`，并支持 `get_assets`/`get_previews`/`update_metadata` 的候选引用模式），CLI 增加 `capabilities`、`candidate`、`find-similar` 与 `job cancel` 命令，桌面桥接白名单同步加入阶段 4.1 方法；Core/CLI/MCP 契约与验收测试已就绪（workspace 387 项测试通过，其中 Core `phase4_1` 15 项、CLI `phase4_1` 3 项、MCP `phase4_1` 3 项；前端 133 项通过）。阶段 4.2 已实现（库 schema v16、Core API v0.32、设计书 v0.21、实现计划 v0.23）：外部/本地/混合部署能力表与局部性、外部/本地用量与出域标记、索引头/代次/回滚、切换预演/固定目标批次/激活/回滚、固定单元调度与取消/恢复/重试、冻结样本空间比较、索引状态/能力查询与用量汇总；CLI 扩展 `analysis provider set`（部署/本地能力/共享图文空间）并新增 `analysis capabilities`、`analysis switch preview/submit/activate/rollback`、`analysis index status/compare` 命令；新增 Core `phase4_2` 18 项与 CLI `phase4_2` 4 项测试（workspace 410 项测试通过，版本检查 37 项）。本轮不改 MCP 工具面（仍 19 个工具、档位 11/13/19；MCP v0.23 仅同步文档引用版本），桌面端新方法桥接与界面留待后续 UI 迭代。阶段 4.3 已实现（库 schema v17、Core API v0.33、MCP v0.25、设计书 v0.22、实现计划 v0.24）：资产权利事实（7 字段显式已知/未知、修订/历史/来源/复核、`assets.rights.get`、`admin.rights.get/revise/backfill/revert`）与独立读取访问规则（`admin.access.rule.get/list/set/delete`，资源/字段/集合范围、全路径过滤与写边界、访问代次与备份/恢复校验）、搜索/facet 权利过滤与访问控制；MCP 工具面扩展为 20 个（12/14/20 档位可见，新增只读 `get_rights`，`search_assets` 过滤与 `list_facets` 显式字段支持权利字段）；CLI 增加 `rights get/revise/backfill/revert` 与 `access-rule list/get/set/delete` 命令，`search --filters` 透传权利过滤；桌面端仅同步管理通道白名单、薄 API 包装与白名单测试（未新增 UI 页面）；新增 Core `phase4_3` 10 项、CLI `phase4_3` 2 项与 MCP `phase4_3` 3 项测试（workspace 425 项测试通过，版本检查 37 项，前端 134 项通过）。阶段 5.1 已实现（库 schema v18、Core API v0.34、MCP v0.27、设计书 v0.23）：资产类别注册表、文件包相对路径与角色、非 PNG 并行内容管线（Aseprite/TexturePacker/LibGDX/Spine 图集、Godot/Unity 描述、文本/Markdown/CSV/TSV/SRT/WebVTT/ASS/HTML/SVG/PDF/ZIP 与 opaque）、内容 profile/units 派生与懒重建、`content.formats/inspect/units/read_unit/preview` 查询、搜索内容定位 `content_locations` 与格式过滤/facet、源包导出处理器、备份/恢复 v18 校验与重建；MCP 工具面扩展为 21 个（13/15/21 档位可见，新增只读 `inspect_content` 封装 `content.*` 五动作，`search_assets` 支持 `format_id`/`format_subtype` 与 `content_locations` 文本定位提示、`list_facets` 显式格式 facet、`read_content` 支持非图片文档与新文件角色、非帧 `get_previews` 保持稳定 `unsupported_type`）；CLI 新增 `content formats/inspect/units/read-unit/preview` 命令并可在导入 manifest 使用非 PNG 文件包；桌面端同步管理通道白名单、薄 API 包装与白名单测试（未新增内容格式 UI）；Core `phase5_1` 11 项、CLI `phase5_1` 2 项、MCP `phase5_1` 3 项测试通过（workspace 453 项测试通过，版本检查 37 项，前端 135 项通过）。阶段 5.2A 已实现（库 schema v19、Core API v0.35、设计书 v0.24）：`asset_classes.timed_media` 支持状态更新，新增 `timed_tracks`/`media_frames`/`media_checkpoints` 与 `content_units` 时间列（备份校验/恢复清空懒重建）；`mp4`/`mov`/`webm`/`mkv`/`avi`/`ogg`/`wav`/`mp3`/`flac`/`m4a`/`aac` 时间媒体格式注册与 `timed_media` 原始文件包导入，受控 `ffprobe`/`ffmpeg` 探测与版本缓存（`derived/media-tools.json`）、轨道 ID/有理时间基/显示几何与帧表；元数据/能力降级（`tool_missing`、损坏 `failed`、纯音频 `no_video_track`）；共享有理数左闭右开采样计划与显示区间帧映射；`previews.timed` 定时编号帧条/联络表与缓存重建；`assets.export` `timed_frames`（`shiori-export-timed` v1，清单可选 `timed_frames`）；`assets.save_as` `scope = "timed"` 序列帧交付（默认 24fps 或显式 timing、`derived_from`/完整来源选择、交付清单从不可变源重抽核对）；新增 Core `phase5_2a` 6 项测试（workspace 459 项测试通过，版本检查 37 项）。阶段 5.2B 已实现（库 schema v20、Core API v0.36、设计书 v0.26）：`transcription` 分析任务（provider 能力/策略/批次/预算/并发/出域/覆盖率，30 秒音频分块 WAV 转写与严格响应校验）、`media_index` 长任务与 `media_checkpoints` 分段检查点/取消/重启续跑/幂等、侧载与内嵌字幕 cue、媒体帧 OCR/视觉向量与 `ocr_frame` 单元、`content.audition` 受控 WAV 试听/缓存、`assets.search` `timed_match`/`timed_matches` 与带时间定位的 `content_locations`、`assets.find_similar` 时间媒体参考/帧命中、`admin.media_index.submit`、schema v20 迁移（分析实体 CHECK 加入 transcription 并新增 `media_index_state`）、备份 v20 校验/恢复清空与后台缺失索引补齐。阶段 5.2 适配与验收已完成（MCP v0.30、设计书 v0.26、Core API v0.36、实现计划 v0.27；库 schema v20）：MCP 工具面保持 21 与档位 13/15/21，扩展 `inspect_content`（`audition` 试听与轨道/时间线/索引/时间定位文本）、`get_previews`（可选 `timed` 定时帧条/联络表）、`export_assets`（`spec.mode = "timed_frames"` 与 `spec.timed`）、`find_similar`（`track_id`/`time_ms` 时间参考与 `timed_match(s)` 文本）、`search_assets`（`timed_match`/`timed_matches` 与带轨道/时间的 `content_locations` 文本，不新增过滤字段/facet）与 `get_job`（`media_index` 阶段/检查点摘要）；CLI 新增 `content audition`、`preview timed`、`media index submit`（`--wait`）并支持 `analysis provider/policy/batch/coverage/usage/switch` 的 `transcription`（不支持 switch 时稳定错误）、`search`/`find-similar` 时间定位文本、`export create --spec timed_frames` 与 `asset save-as --selection timed` 透传、`job list/get` 显示 `media_index`；桌面端仅同步 `previews.timed`/`content.audition`/`admin.media_index.submit` 白名单、薄 API 包装与 `methods.test.ts`（未新增时间媒体 UI）；新增 MCP `phase5_2` 3 项与 CLI `phase5_2` 2 项测试（FFmpeg 条件跳过诚实，空 `PATH` 覆盖 `tool_missing`），workspace 494 项测试通过（`shiori-api` 30、`shiori-core` 327、`shiori-cli` 30、`shiori-desktop` 46、`shiori-mcp` 61；前端 136 项、桌面 Rust 46 项），`fmt`/`clippy`/`check-versions`（工具面 21/13/15/21）与 `pnpm --dir apps/desktop build` 通过；验收记录见[阶段 5.2 实测验收记录](./handbook/04-acceptance.md#阶段-52-实测验收记录2026-12-24)。阶段 5.2 之后的完整版其他能力尚未实现。当前接口与运维契约见 Core API v0.36、MCP v0.30 与设计书 v0.26，库 schema 为 v20。阶段 3.2/3.3 的能力清单、测试入口、契约链接与 2026-12-20 本地实测结果见[阶段 3.2 实测验收记录](./handbook/04-acceptance.md#阶段-32-实测验收记录)与[阶段 3.3 实测验收记录](./handbook/04-acceptance.md#阶段-33-实测验收记录)；0.2.0 迭代的本地 Linux 验证（版本检查 37 项、前端 132 项与构建、workspace 364 项测试、桌面 Rust 46 项、`fmt`/`clippy`）与未验证项见[0.2.0 桌面体验迭代验收记录](./handbook/04-acceptance.md#020-桌面体验迭代验收记录2026-12-22)；GitHub Actions 实跑、Windows 原生、Arch 实机、原生对话框/拖拽/Tauri 窗口点击与真实外部模型仍待验证（见[发布记录](./release/v1.md)）。按下表选择交付目标，从第 3 节查找具体步骤。

| 交付点 | 用户此时能完成的事 | 实施手册 |
|---|---|---|
| MVP 试用版 | 人类从 CLI 导入静态图和规则图集，AI 在 UI 关闭时通过只读 MCP 搜索、看预览并取得指定版本 | [从骨架到第一次选对素材](./handbook/01-mvp.md) |
| v1 单机版 | 导入后可选择后台分析的时间和预算，也可让 AI 按批补写描述。AI 按语义和画面找素材，在授权内完成内容操作。人类可监督、纠错和恢复 | [单库完整交付](./handbook/02-v1.md) |
| 完整版 | AI 在多库、多种媒体和多人环境中检索与交付素材，覆盖第 5 节全部暂缓项及设计书的后续能力 | [扩展与协作](./handbook/03-full.md) |
| 每次发布 | 复现选材任务、核对权限和数据一致性、验证升级恢复、逐条签收设计 | [验收与设计覆盖表](./handbook/04-acceptance.md) |

设计书中的“第一版”对应 v1。MVP 是 v1 的提前试用点，沿用同一库格式的迁移路径。本文的阶段号用于安排工作，软件包版本由实际发布决定。系统行为以[设计书](./DESIGN.md)为准，接口字段、错误码与工具 schema 在实现对应功能前单独建契约。

## 1. 技术基线

- **语言与进程**：Core、CLI、MCP 适配器使用 Rust。Core 是本地常驻 daemon，MCP 是独立进程，CLI 管理 Core 生命周期并提供脚本和管理命令。
- **工程布局**：根 Cargo workspace 包含 `crates/shiori-core`（Core 库与 `shiori-core` 可执行文件）、`crates/shiori-cli`（可执行文件 `shiori`）、`crates/shiori-mcp`（可执行文件 `shiori-mcp`）和 `apps/desktop/src-tauri`。桌面前端位于 `apps/desktop`，使用 Vue 3、TypeScript、Vite、Tailwind CSS 4、daisyUI 5 和 pnpm。Arch 打包配方位于 `packaging/arch`，入口为 `scripts/package-arch.mjs`。
- **UI**：Tauri 2 桌面应用，作为独立渲染层通过 Core API 访问数据。首次使用进入 `WelcomeView`，可创建或打开本地素材库并记录最近素材库（本地偏好保存在桌面端，不进入库）；主界面壳按 素材库/导入/智能体/待处理/设置 五个视图组织，`SettingsView` 的“系统与诊断”保留 `StatusView` 的 Core 启停/重启与维护、索引重建、任务诊断。桌面应用可以受控启动、停止、重启独立的 Core 进程（默认定位同目录 `shiori-core`，调试构建可用 `SHIORI_CORE_BIN` 覆盖；切换素材库会先停止当前 Core；仅经管理通道 `admin.shutdown` 与进程管理交互），但不内嵌 Core；UI 退出不终止 Core 和 MCP。桌面壳可通过 Rust 桥接调用原生文件/文件夹对话框、保存文本文件、本地偏好读写、受控上传会话准备/取消与 MCP 配置备份写入，不直接访问数据库、Blob 或派生索引。
- **本地通信**：Linux 使用 UDS 或回环 HTTP，Windows 使用命名管道或回环 HTTP；HTTP 始终要求鉴权并校验 Host/Origin。MCP 默认 stdio，以 `SHIORI_LIBRARY_DIR`/`--library` 配置素材库目录时由适配器自动解析内部运行时目录（与 CLI/桌面默认一致，`--runtime-dir`/`SHIORI_RUNTIME_DIR` 可覆盖），启动时核对 `library.json` 库身份并在 Core 未运行时启动或复用独立 Core（`SHIORI_CORE_BIN` 或同目录 `shiori-core`；失败时配置错误退出码 2、Core 启动/连接/库不匹配退出码 1；Core 运行在自定义运行时目录时需提供相同 `SHIORI_RUNTIME_DIR`/`--runtime-dir`；已启动的独立 Core 不因适配器自身认证/校验失败被停止；工具/资源读取前均核验库身份，自动会话缓存仅在核验通过后写入）；只配置运行时目录时保持旧行为且不自动启动 Core。另由 `shiori-mcp http [--library DIR] [--runtime-dir DIR] --listen IP:PORT [--allow-origin ORIGIN]... [--ready-file FILE]` 提供鉴权回环 HTTP（仅字面量回环 IP、显式 token 仅环境变量，未设置时自动打开只读会话并将 bearer 写入私有 ready-file 的 `token` 字段、Host/Origin/Content-Type/Accept/4 MiB 校验、JSON-RPC 单对象或 batch≤32、SSE 服务器通知、无 GET/DELETE 会话端点；代码在 `crates/shiori-mcp/src/main.rs`、`core_launch.rs` 与独立 HTTP 模块中复用同一 `Server` 逻辑/状态）。契约与测试矩阵见 [MCP 契约](./contracts/mcp.md) §1、§8。
- **平台与构建**：支持 Linux 和 Windows。`.github/workflows/ci.yml` 使用 GitHub Actions 的 Linux、Windows 原生 runner 矩阵，安装 pnpm、Node.js、Rust 和 Linux Tauri 依赖，运行 `pnpm --dir apps/desktop test`（前端单元测试）、构建前端、执行 Cargo 格式检查/静态检查/测试（`cargo test --workspace --locked` 包含 `cargo test -p shiori-desktop --locked` 的 Core 生命周期测试），并执行 `tauri build --debug --no-bundle` 验证桌面应用；独立的 `arch-package` job 在 `archlinux:base-devel` 容器中运行 makepkg，产出 `.pkg.tar.zst` 并上传 artifact。Linux 使用 WebKitGTK，Windows 使用 WebView2。
- **发布工件与冒烟**：`scripts/check-versions.mjs` 校验应用版本（Cargo workspace、`package.json`、`tauri.conf.json`、`PKGBUILD`）、契约与手册文头、库 schema、MCP 工具面（13/15/21）及 Tauri major/minor 与 `Cargo.lock`/`pnpm-lock.yaml` 对齐；`scripts/package-release.mjs` 打包 Linux `tar.gz` 与 Windows `zip` 工件（`shiori-core`、`shiori`、`shiori-mcp`、`shiori-desktop`、`INSTALL.md`、`RELEASE.json`、`SHA256SUMS`；Linux 另含桌面入口与图标）并支持 `--verify`（归档文件或包含唯一归档的目录）/`--extract-dir`；`scripts/release-smoke.mjs` 在干净目录执行首个搜索任务冒烟（启动 Core、CLI 导入样本、`asset get`、stdio 与回环 HTTP MCP 搜索/预览读取，含错误 Host 403）并输出 JSON 摘要。CI 的 `release`/`release-smoke` 任务在 Linux、Windows 原生 runner 上配置生成并冒烟工件，`arch-package` 在 Arch 容器构建、安装并验证 `.pkg.tar.zst`；实际运行结果与签名记录见 `docs/release/v1.md`（2026-12-20 已填 Linux 本地实测；Windows 原生、Arch 实机、发布版桌面二进制与 CI 运行结果仍待验证，未执行的平台或模型不标记为已验证）。`RELEASE.json` 记录应用版本、提交、契约与手册版本、库 schema 版本、工具面 21 个、Tauri crate 与 JS 依赖版本、工件哈希、升级说明与已验证模型组合。安装与操作说明维护在 `packaging/release/INSTALL.md`。
- **模型供应**：模型通过可插拔的 provider 接口接入；第一版使用外部模型，后续可替换或混用本地模型。模型提供方声明外部/本地/混合部署与本地能力，本地任务免外调授权并记录零外部调用计数；模型提供方、模型名、版本与向量空间写入派生记录；索引头记录各任务查询使用的模型空间与代次，切换模型只重建派生索引，旧空间数据保留。外部调用记录出域日志和审计。
- **分析调度**由 Core 根据 outbox 和持久化任务记录执行。基础处理独立完成。各类模型任务分别配置触发方式，共用库级分析预算和并发上限。UI 与 CLI 通过 Core API 读取进度、预演和提交批次。[设计书 §8.8](./DESIGN.md#88-分析调度与覆盖率)
- **权威数据库**：SQLite（WAL）存储权威目录；Core 是唯一写者，事务包含元数据、审计和 outbox。
- **内容仓库**：本地内容寻址文件仓库。暂存写入 → 校验 → 原子重命名；Blob 只由 Core 写入，孤立 Blob 由 GC 清理。
- **检索存储**：FTS 和向量索引位于派生层，按来源版本和提取器版本重建；中文短词检索包含兜底路径。
- Worker 通过可替换的处理器执行解码、抽帧、转码、OCR、模型推理和缩略图生成。大媒体流式处理，计算与外部进程调用在 Core 写事务和全局锁之外执行。
- **事件一致性**：权威事务与 outbox 同事务提交；索引和缓存任务可重放，索引可由权威状态与派生原始输出完整重建。
- **升级与迁移**：schema 与工具契约带版本；Core 启动时先备份权威数据库与 `library.json`，再自动执行向前迁移；遇到高于支持的 schema 明确拒绝启动（退出码 4），不迁移也不写入。迁移中断后重试：迁移在单一事务中执行，崩溃回滚后再次启动会重新检测旧 schema、生成新备份并重试；若数据库已迁移而流中断，启动按 `schema_migrations` 当前版本前进并更新 `library.json`。旧 Core 遇到更高 schema 退出码 4，不迁移也不写入（文档化保持行为，测试与发布验收覆盖）。
- **可观测性**：结构化日志、任务状态、事件游标、索引覆盖率和检索指标；`admin.jobs.diagnose`/`shiori job diagnose` 汇总队列、outbox、reconcile、未注册 runner 与 stuck/retry 发现；`admin.maintenance.rebuild_index`/`shiori maintenance rebuild-index` 清理派生物并安排重建。日志不记录凭证、会话密钥或未授权的大块内容。
- **备份与恢复**：`admin.backup.create` 生成自包含备份目录（规范化 `backup.json` 清单、一致 SQLite 快照、`library.json`、未 `purged` 资产引用的 Blob；不含派生/临时/旧备份/锁/运行时/秘密值），备份期间保护快照引用的 Blob 不被 GC/物理清除删除。`admin.backup.verify` 只读校验清单/哈希/Blob/引用完整性（缺失核心表判无效）；`admin.backup.restore` 在运行中 Core 上恢复到全新目标库路径（同文件系统暂存、校验、低 schema 向前迁移、撤销旧会话需重签、清幂等/派生/草稿/上传会话、queued/running 任务与交付标失败、保留权威/审计/事件/分析配置/用量/导入根、写恢复审计、原子改名），不替换当前服务的库，启动后按权威重建索引/预览。备份/恢复暂存使用标记文件与进程锁清理未完成操作，崩溃后按待记账发布恢复且不占用预先存在的目标路径；路径执行可移植性与别名拒绝校验。CLI 见 §1.3。

### 1.1 首次落地顺序

1. 在 `crates/` 规划独立的 `shiori-api` 契约与客户端库。三个适配器共用请求、响应、错误和事件类型。领域策略、事务及检索只在 `shiori-core` 实现。新增成员时同步 workspace、锁文件和实际目录说明。
2. Core API 先接 Linux UDS 和 Windows 命名管道。MVP 用 MCP stdio，v1 补齐回环 HTTP 和桌面端。两个平台用相同契约和场景验收。
3. 先以受控事实过滤、词法检索和编号预览建立基线。v1 接入外部模型，对比文本向量、图文跨模态召回和帧级重排的收益。完整版接入本地与混合模型。

### 1.2 新增媒体处理器

v1 在 `shiori-core` 内定义 Rust `Processor` 接口，随构建注册受信任的实现。Core 从注册表选择实现，Worker 提供任务运行环境。处理器可调用库或封装外部程序。以同一操作接入第二个实现时，按以下步骤验证可替换性。[设计书 §3.5](./DESIGN.md#35-可插拔处理器)

1. 声明处理器标识与版本、输入类型、支持的操作和输出规格。启动时探测依赖及实际版本，按部署配置的优先顺序选择可用实现，将选择结果固定到任务。
2. 实现参数校验和处理逻辑，复用 Worker 的输入读取、资源限制、进度报告与派生输出空间。处理器用受控程序和参数列表启动外部工具，将工具标识和实际版本纳入缓存键与交付清单。
3. 用同一组样本对照两种实现的产物清单、帧序和像素。验证处理器缺失、执行中断及升级后的缓存行为。新增对外操作或交付规格时，先更新设计和接口契约。

### 1.3 CLI 运维与发布命令约定

`shiori` 的运行时目录由全局 `--runtime-dir` 或 `SHIORI_RUNTIME_DIR` 指定，`--json` 输出结构化 JSON；文本输出使用稳定 snake_case 枚举名，不打印 token、秘密或未授权内容。阶段 3.2/3.3 与阶段 4.1 已实现以下入口（参数细节与 Core 方法字段见 [Core API 契约](./contracts/core-api.md) v0.31 §8.38–§8.50）：

| 命令 | 对应 Core 方法与行为 |
|---|---|
| `shiori export create --target-dir DIR --items <JSON_OR_FILE> [--relative-dir PATH] [--spec <JSON_OR_FILE>] [--wait] [--idempotency-key KEY]` | `assets.export`（只读；经 data 通道按当前会话或 admin）；`--target-dir` 必须是库与运行时目录之外的绝对目录，`--relative-dir` 为其中新子目录（默认 `shiori-export-<delivery_id>`）；`--wait` 轮询 `jobs.get` 直至终态并打印 `ExportJobResult` 摘要 |
| `shiori export list [--status queued\|running\|delivered\|failed] [--limit N] [--cursor C]` / `get --delivery-id ID [--include-manifest]` | `deliveries.list` / `deliveries.get`；展示交付摘要与 `target_path`，可选清单字符串 |
| `shiori asset save-as --asset-id ID [--version-id VID] [--selection <JSON_OR_FILE>] [--placement PATH] [--metadata <JSON_OR_FILE>] [--delivery-id ID --delivery-item-index N] [--wait] [--idempotency-key KEY]` | `assets.save_as`；`--wait` 直至任务终态并返回 `SaveAsJobResult`；`selection`/`metadata` 接受内联 JSON 或文件 |
| `shiori approval request --action ACTION --params <JSON_OR_FILE> [--target-session ID] [--idempotency-key KEY]` / `list [--status ...] [--action ...] [--session ID] [--limit N] [--cursor C]` / `get --approval-id ID` / `decide --approval-id ID --decision approve\|deny [--reason TEXT] [--idempotency-key KEY]` / `execute --approval-id ID [--idempotency-key KEY]` / `revoke --approval-id ID [--reason TEXT] [--idempotency-key KEY]` / `policy get` / `policy set [--bulk-delete-threshold N] [--approval-ttl-seconds N] [--restricted-field-approval true\|false] [--max-pending-per-session N] [--idempotency-key KEY]` | `approval.request`（data 会话按动作权限）与 `admin.approval.*`（仅管理员通道）；`request` 输出审批 ID/状态/期限，`execute` 输出 `ApprovalExecuteResult`；数据会话读取审批列表/详情需管理员通道 |
| `shiori backup create --destination DIR [--idempotency-key KEY]`（别名 `--dest`）/ `verify --path DIR` / `restore --backup-path DIR --target-path DIR [--expected-snapshot-sha256 HEX] [--idempotency-key KEY]`（别名 `--from`、`--to`、`--expected-sha256`） | `admin.backup.create/verify/restore`；restore 输出 `RestoreResult` 与是否需要重签会话/重建派生；不自动切换当前 Core 的库 |
| `shiori maintenance rebuild-index [--scope all\|search] [--wait] [--timeout-seconds N] [--idempotency-key KEY]` | `admin.maintenance.rebuild_index`；`--wait` 轮询 `admin.jobs.diagnose` 直到 outbox 清空、`search_documents_reconcile = false` 且无排队/进行中的派生相关任务（无关任务不阻塞；默认超时 60 秒） |
| `shiori job diagnose [--job-id ID] [--stale-after-seconds N] [--limit N]` | `admin.jobs.diagnose`；只读输出队列、outbox、reconcile、已注册任务类型、任务诊断与 findings |
| `shiori core restart [--library DIR] [--timeout-seconds N]` | 读取当前 Core 的 `admin.server.info` 取得库路径与运行时目录；调用 `admin.shutdown` 等待端点消失后用同一 `shiori-core`（`SHIORI_CORE_BIN` 或同目录）以相同 `--library`/`--runtime-dir` 启动并等待就绪（默认 10 秒）；Core 未运行时退出码 1；重启期间不依赖 systemd |
| `shiori core upgrade [--library DIR] [--core-bin PATH] [--timeout-seconds N]` | 新二进制取 `--core-bin`、`SHIORI_CORE_BIN` 或同目录 `shiori-core`；先按 restart 的方式停止旧 Core，再由新 Core 启动完成迁移前备份与向前迁移；等待就绪（默认 10 秒）；成功输出版本/schema 与迁移备份目录（如适用），失败输出新 Core 退出码与 `<library>/backups/` 下最近迁移备份目录并返回对应非零退出码。不自动回滚；不依赖 systemd |
| `shiori capabilities [--json]` | `session.capabilities`（管理员通道）；输出当前主体、有效档位（管理通道为 `null`）、库标识、允许方法、任务范围、候选集限额与大小上限摘要，不打印令牌 |
| `shiori candidate create --items <JSON_OR_FILE> [--name NAME] [--ttl-seconds N] [--capacity N] [--idempotency-key KEY]` / `get --candidate-set-id ID` / `update --candidate-set-id ID --expected-revision N --items <JSON_OR_FILE> [--mode replace\|append] [--idempotency-key KEY]` / `delete --candidate-set-id ID [--idempotency-key KEY]` / `list [--limit N]` / `preview --candidate-set-id ID --index N --kind frame\|contact_sheet\|filmstrip\|slot_overlay [--sequence NAME] [--frame-key KEY] [--background checkerboard\|light\|dark] [--columns N] [--output FILE]` / `write-metadata --candidate-set-id ID --items <JSON_OR_FILE> [--dry-run] [--atomic] [--approval-id ID] [--idempotency-key KEY]` | `candidates.create/get/update/delete/list/preview/update_metadata`；`create`/`update`/`delete`/`write-metadata` 支持幂等键，`update` 需要 `--expected-revision`；`preview` 使用捕获版本并可选写 PNG；`write-metadata` 按捕获版本/修订写回并返回逐项结果（`stale_version`/`stale_revision` 等） |
| `shiori find-similar --reference <JSON_OR_FILE> [--granularity asset\|frame] [--limit N] [--filters <JSON_OR_FILE>] [--preview-kind contact_sheet\|filmstrip] [--preview-background ...] [--preview-columns N] [--preview-inline] [--include-same-asset] [--include-identical-sources] [--cursor C]` | `assets.find_similar`；`--reference` 为内联 JSON 或文件，接受 `asset_id`（可带 `version_id`/`sequence_name`/`frame_key`）或 `candidate_set_id`+`index`；输出 `FindSimilarResult`（文本摘要或 `--json`） |
| `shiori job cancel --job-id ID [--reason TEXT] [--json]` | `jobs.cancel`；输出 `cancel_outcome`、前后状态、`cancelled`、原因、`published_outputs` 摘要与消息 |
| `shiori content formats [--json]` / `inspect --asset-id ID [--version-id VID] [--include-units] [--units-limit N] [--units-cursor C]` / `units --asset-id ID [--version-id VID] [--kind KIND] [--limit N] [--cursor C]` / `read-unit --asset-id ID --unit-id U [--version-id VID] [--offset N] [--max-chars N]` / `preview --asset-id ID [--version-id VID] [--unit-id U] [--page N] [--time-ms MS] [--max-chars N] [--limit N]` | `content.formats`/`content.inspect`/`content.units`/`content.read_unit`/`content.preview`；输出格式能力/工具版本、解析状态、profile、单元定位符、字符范围读取与受控文档/表格/字幕/归档预览；文本输出不输出脚本/主动内容或内部路径，`--json` 输出 Core DTO 原样字段 |

- **发布与版本校验脚本**：`node scripts/check-versions.mjs [--json]` 校验应用版本、契约与手册文头、schema 与工具面/Tauri 依赖对齐；`node scripts/package-release.mjs --target linux-x64|windows-x64 ...` 产出 `RELEASE.json`/`SHA256SUMS`/sidecar 并支持 `--verify`（归档文件或包含唯一归档的目录）/`--extract-dir`；`node scripts/release-smoke.mjs --bin-dir DIR --platform linux|windows` 执行干净安装首搜冒烟（正式发布不得跳过 HTTP）；`scripts/package-arch.mjs` 负责 Arch 打包。安装/升级步骤在 `packaging/release/INSTALL.md`，本地实测与待填平台项在 `docs/release/v1.md`。

- **退出码**：`0` 成功；`1` Core API 错误、操作失败、Core 未运行/等待超时或运行期错误；`2` 命令行语法/配置/参数错误（clap 错误、非法 `--listen`/`--allow-origin`、MCP 配置缺失等）；`shiori core start`/`restart`/`upgrade` 在 Core 子进程启动阶段失败时传播 Core 的启动退出码（`shiori-core`：`1` 内部错误、`2` 非法参数、`3` 已有实例、`4` 不支持的库 schema、`5` 权限、`6` 运行时/I/O）。已有 `core start`/`status`/`stop` 行为保持不变。
- **迁移中断与旧 Core**：Core 启动在取得库锁后先备份权威数据库与 `library.json`，再在单一 SQLite 事务中执行全部待执行向前迁移；任一步失败整体回滚并保留备份。迁移过程中被中断后再次启动：旧 schema 未提交则重新生成备份并重试；若已在中断前提交则按 `schema_migrations` 前进并更新 `library.json`。旧 Core 打开高于自身支持的 schema 时以退出码 `4` 拒绝启动，不迁移也不写入；测试与验收需保留该行为。
- **桌面端与发布**：桌面管理通道白名单新增 `admin.trash.list`（`apps/desktop/src/core/methods.ts` 与 `src-tauri/src/lib.rs` 保持一致）；`admin.upload_session.*` 仍不暴露为直通白名单方法，导入上传由 `import_upload_prepare`/`import_upload_abort`/`import_upload_cancel` 在 Rust 桥接内直连管理通道完成。Rust 桥接同时提供 `core_start`/`core_stop`/`core_restart`、`library_create`/`library_open`、原生对话框（`desktop_pick_directory`/`desktop_pick_files`/`desktop_pick_file`/`desktop_pick_mcp_config`/`desktop_save_text_file`）、`desktop_preferences_get`/`desktop_preferences_save`、`desktop_info`、`mcp_config_preview`/`mcp_config_install`、`mcp_http_start`/`mcp_http_status`/`mcp_http_stop`/`mcp_http_stop_all`；MCP 配置写入仅接受文件选择器选中的路径并先返回合并预览，托管 HTTP 服务仅绑定回环地址、令牌不进入偏好/日志并在 Core 生命周期转换或智能体删除/撤销时停止。前端按五视图重组，包含首次使用 `WelcomeView`、受控上传导入向导、连接 AI 向导、智能体卡片与权限、待处理审批/任务与提醒徽标、回收站浏览/恢复、重分组设置与诊断。`desktop_info` 额外返回 `default_runtime_dir` 供向导判断是否需要写入 `SHIORI_RUNTIME_DIR`；托管 HTTP 启动子进程时清除继承的 `SHIORI_LIBRARY_DIR`。测试命令为 `pnpm --dir apps/desktop test`（132 项）与 `cargo test -p shiori-desktop --locked`（46 项，含真实 Core 生命周期与桌面桥接测试）。发布工件与版本对齐见 §1“发布工件与冒烟”及 `packaging/release/INSTALL.md`/`docs/release/v1.md`。

## 2. 第一版交付范围

- 单机、单库的 Core daemon、CLI 生命周期管理、命令/查询/事件 API；同一 Core 支持多个本地 AI 会话并发接入；
- 权威数据库、内容寻址 Blob、不可变版本、7 天回收站与恢复、元数据修订与审计；
- 会话凭证与三档能力，由 Core 统一执行；MCP 工具可见性裁剪；第一版只做单库和档位授权，不做集合/字段级 ACL；提档/受限字段/超阈值批量删除/管理员清除经人工审批（AI 不能批准）；
- MCP 独立于 UI，交付设计书 §7.2 的 21 个工具（阶段 4.1 起含相似检索、候选集管理、任务取消与能力查询；阶段 4.3 起含权利读取 `get_rights` 与搜索/facet 权利过滤；阶段 5.1 起含只读 `inspect_content`、搜索格式过滤/`content_locations` 定位提示与 facet 格式字段），含分批补标、恢复、只读直接导出和任务查询；本机 stdio 与鉴权回环 HTTP 行为一致。
- 只读直接导出（目标目录路径安全校验、全有或全无原子发布、版本化清单、交付记录、崩溃恢复）、另存为新资产（来源版本与派生关系）、备份校验与恢复到新库路径、索引重建和任务诊断。
- 首版运行时资产类型：静态图和帧序列（规则网格、显式帧列表、多文件序列）；视频、音频、3D、Spine、Live2D 按设计书第 5.8 节的扩展边界预留；
- 版本化帧结构、序列、带编号预览和切分确认；
- 语义分析与画面文字 OCR 默认手动触发（OCR 默认禁用）。文本向量和视觉向量各自启用并授权后默认自动维护。四类任务都支持自动、手动和定时批量处理。手动批次支持按资产类型或 ID 清单预演和提交。UI 与 CLI 展示覆盖率、用量和待处理原因。
- 文本/向量/视觉混合检索、帧级检索、视觉近似副本合并、可选多模态短名单重排、渐进式预览和评估集。
- Tauri 2 桌面界面面向普通用户重做：首次使用创建/打开素材库与最近列表，素材库/导入/智能体/待处理/设置五视图；受控上传导入向导（拖拽、文件/文件夹、自动帧结构检测与草稿预览）、连接 AI 向导（DSH/通用 MCP 预设，本地 stdio 或桌面托管的回环 HTTP，备份合并配置）、智能体档案与权限/撤销、待处理审批与失败任务卡片及提醒徽标、回收站浏览与恢复、设置按 AI 与分析/导出与交付/数据与备份/规则/系统与诊断分组；并覆盖授权/撤销、活动与审计、导入与切分确认、预览、例外处理、审批、审批策略/备份恢复设置、直接目标导出/交付列表/另存、索引重建与任务诊断；
- 通过 GitHub Actions 产出 Linux、Windows 原生 release 工件（Core/CLI/MCP/桌面可执行文件、安装说明、`RELEASE.json`、`SHA256SUMS`；Linux `tar.gz`/Windows `zip`）、Arch Linux 的 `.pkg.tar.zst` 包，并在干净环境安装后执行首个搜索任务（Core+CLI+stdio/HTTP MCP）冒烟与归档。

## 3. 实施顺序

每一行的前置列指向必须先具备的能力。试用版沿 0.1 至 1.2 顺序实施。v1 后可以并行推进检索、媒体与部署，阶段 7 合并验收全部成果。当前 0.1–3.3、阶段 4.1、4.2、4.3、5.1 与 5.2 已实现（Core/API/契约、CLI、MCP 与验收完成；桌面端阶段 4.1/4.3/5.1/5.2 仅同步桥接白名单与薄包装，阶段 4.2 新方法桥接未同步；库 schema v20；阶段 1.3 记录见[验收与设计覆盖表](./handbook/04-acceptance.md#阶段-13-实测验收记录)，阶段 2 见[阶段 2 实测验收记录](./handbook/04-acceptance.md#阶段-2-实测验收记录)，阶段 3.1 见[阶段 3.1 实测验收记录](./handbook/04-acceptance.md#阶段-31-实测验收记录)，阶段 3.2 见[阶段 3.2 实测验收记录](./handbook/04-acceptance.md#阶段-32-实测验收记录)，阶段 3.3 见[阶段 3.3 实测验收记录](./handbook/04-acceptance.md#阶段-33-实测验收记录)，阶段 4.1 见[阶段 4.1 实测验收记录](./handbook/04-acceptance.md#阶段-41-实测验收记录2026-12-23)，阶段 4.2 见[阶段 4.2 实测验收记录](./handbook/04-acceptance.md#阶段-42-实测验收记录2026-12-23)，阶段 4.3 见[阶段 4.3 实测验收记录](./handbook/04-acceptance.md#阶段-43-实测验收记录2026-12-23)，检索评估见[评估报告](./reports/v1-retrieval-eval.md)）；阶段 4.3 完整版其余后续阶段尚未实施。阶段 3.2/3.3 记录已补齐 2026-12-20 本地 Linux 实测结果与未验证项，最终跨平台/CI 发布证据见[发布记录](./release/v1.md)。

| 阶段 | 前置 | 可复验的交付结果 | 实施步骤 |
|---|---|---|---|
| 0.1 | 当前骨架 | 同一份样本清单能判断搜索、预览与取回的内容是否一致 | [契约与样本](./handbook/01-mvp.md#01-契约与样本) |
| 0.2 | 0.1 | 两个客户端连接同一个无界面 Core，撤销其中一个会话后另一个仍可查询 | [常驻进程与会话](./handbook/01-mvp.md#02-常驻进程与会话) |
| 0.3 | 0.2 | 事务失败、提交后断线和进程重启均有可验证的恢复结果 | [存储与任务](./handbook/01-mvp.md#03-存储与任务) |
| 1.1 | 0.3 | 注册帧预览处理器，通过 CLI 导入合成图集，按版本重现帧条并逐像素核对 | [入库与预览](./handbook/01-mvp.md#11-入库与预览) |
| 1.2 | 1.1 | **MVP** 可用 6 个只读工具完成搜索、确认、取回 | [只读 MCP](./handbook/01-mvp.md#12-只读-mcp) |
| 1.3 | 1.2 | 完成全部首版帧模式和混合检索，通过 CLI 验证三种分析策略、预算与历史素材补算，实测多语言召回 | [混合检索](./handbook/02-v1.md#13-混合检索) |
| 2 | 1.3 | 2 个元数据工具支持并发整理、字段策略和撤销。AI 可分批补标，桌面端可查看覆盖率和操作来源 | [元数据与监督](./handbook/02-v1.md#2-元数据与监督) |
| 3.1 | 2 | 6 个内容工具覆盖导入、替换、帧结构、移动、删除和恢复 | [内容与生命周期](./handbook/02-v1.md#31-内容与生命周期) |
| 3.2 | 3.1 | （已实现）受控导出补齐第 15 个工具，完成审批、拆分、备份和恢复演练 | [交付与运维](./handbook/02-v1.md#32-交付与运维) |
| 3.3 | 3.2 | （已实现）**v1** 可从试用库升级，Linux、Windows、Arch 交付物可安装复验 | [单机发布](./handbook/02-v1.md#33-单机发布) |
| 4.1 | 3.3 | （已实现）会话候选集、参考帧相似检索、任务取消与能力查询可用（库 schema v15、Core API v0.31、MCP v0.23、CLI 与桌面桥接白名单已同步） | [连续选材](./handbook/03-full.md#41-连续选材) |
| 4.2 | 3.3 | （已实现，库 schema v16、Core API v0.32、CLI 与验收完成；MCP 工具面保持 19 个，桌面新方法桥接未同步）本地、外部和混合模型能切换，权威数据及版本引用可复用 | [模型切换](./handbook/03-full.md#42-模型切换) |
| 4.3 | 3.3 | （已实现，库 schema v17、Core API v0.33、MCP v0.25、CLI 与验收完成；桌面白名单/薄包装同步，UI 未新增）权利字段可审计，独立访问控制覆盖资源与字段的读取范围 | [权利与读取范围](./handbook/03-full.md#43-权利与读取范围) |
| 5.1 | 3.3 | （已实现，库 schema v18、Core API v0.34、MCP v0.27；MCP 21 工具与 13/15/21 档位、CLI content 命令与桌面白名单同步完成）图集、引擎格式和文档能从文件包定位到帧、页或片段 | [格式适配](./handbook/03-full.md#51-格式适配) |
| 5.2 | 5.1 | （已实现，库 schema v20、Core API v0.36、MCP v0.30、CLI/桌面适配与验收完成；MCP 工具面保持 21/13/15/21）视频和音频可按片段检索、预览与交付，接入 FFmpeg 处理器并验证视频转序列帧 | [视频与音频](./handbook/03-full.md#52-视频与音频) |
| 5.2A | 5.1 | （已实现并纳入阶段 5.2 适配与验收，库 schema v19、Core API v0.35、设计书 v0.24）时间媒体导入/轨道探测、共享采样计划、定时预览/导出与火花视频序列帧另存可用；转写/字幕/OCR/音频试听/长任务检查点属于 5.2B | [视频与音频](./handbook/03-full.md#从火花视频交付序列帧) |
| 5.2B | 5.2A | （已实现并纳入阶段 5.2 适配与验收，库 schema v20、Core API v0.36、MCP v0.30、设计书 v0.26）时间媒体可按字幕、转写、OCR 与参考帧检索/定位，`content.audition` 受控试听与 `media_index` 检查点长任务可用；版本/模型空间隔离与降级验证 | [视频与音频](./handbook/03-full.md#52-视频与音频) |
| 5.3 | 5.1 | 3D、Spine、Live2D 的文件包与预览可按版本复现 | [模型与骨骼动画](./handbook/03-full.md#53-模型与骨骼动画) |
| 6.1 | 4.1、4.3 | 多库选择、跨库检索和移动支持中断恢复 | [多库](./handbook/03-full.md#61-多库) |
| 6.2 | 6.1 | 多主机远程部署可验证租户隔离与故障恢复 | [远程与多租户](./handbook/03-full.md#62-远程与多租户) |
| 6.3 | 6.2 | 多人实时协作可验证并发冲突、断线重连和撤销 | [实时协作](./handbook/03-full.md#63-实时协作) |
| 7 | 4.1–4.3、5.1–5.3、6.1–6.3 | **完整版** 可从历史库升级，全量设计均有运行证据 | [联合验收](./handbook/03-full.md#7-联合验收) |

### 阶段 5.1 格式适配交付

交付范围：库 schema v18（`asset_classes` 注册表及 `assets` 外键重建、`version_file_refs.relative_path`、`content_profiles`、`content_units`、`search_documents.content_json`）；`AssetClass`/`FrameStructureMode::None`/`FileRole` 扩展；格式注册表与能力矩阵、非 PNG 文件包导入/替换/检测与逐项失败隔离；Aseprite/TexturePacker/LibGDX/Spine 图集、Godot `.tres`、Unity `.meta`、文本/表格/字幕/HTML/SVG/PDF/ZIP/opaque 解析；`content.formats/inspect/units/read_unit/preview`、搜索内容定位与格式过滤/facet、源包导出与清单扩展、非帧另存拒绝、v18 备份校验与恢复清空重建、索引重建内容修复；`docs/DESIGN.md` v0.23、`docs/contracts/core-api.md` v0.34 与 `docs/contracts/mcp.md` v0.26 引用同步。PDF/ZIP 外部工具经探测与受控 runner 执行，缺工具以 `tool_missing` 降级并保持文件可读可导出。

验收：`cargo test --workspace --locked` 通过（453 项；Core `phase5_1` 11 项覆盖合成图集/引擎/文本/表格/字幕/HTML/SVG/PDF/ZIP 解析、缺失依赖与同批隔离、跨格式几何对比、内容定位搜索与 ACL、受控预览、源包导出复验、schema v18 迁移与备份负向校验/恢复重建；CLI `phase5_1` 2 项覆盖非 PNG manifest 导入、content 命令与工具缺失降级；MCP `phase5_1` 3 项覆盖 21 工具/13/15/21 档位、`inspect_content` 全动作与校验、格式过滤/定位、隐藏资产与受限访问；`phase4_3` MCP/HTTP 21 工具矩阵与既有套件通过）；`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo fmt --all -- --check`、`node scripts/check-versions.mjs --json`（37 项）、`pnpm --dir apps/desktop test`（135 项）与构建通过；格式版本矩阵、各格式族正常/缺件/换版/损坏样本与工具缺失证据见[阶段 5.1 实测验收记录](./handbook/04-acceptance.md#阶段-51-实测验收记录2026-12-23)。

### 阶段 5.2A 时间媒体与采样交付

交付范围：库 schema v19（`asset_classes.timed_media` 支持状态、`timed_tracks`、`media_frames`、`media_checkpoints`、`content_units` 的 `track_id`/`start_ms`/`end_ms` 与索引，备份 v19 校验与恢复清空懒重建）；`timed_media` 容器格式注册与原始文件包导入/探测（`ffprobe` 轨道/帧时间基、显示几何/旋转/SAR、稳定轨道 ID `v0`/`a0`/`s0`/`d0`）、受控 `ffmpeg`/`ffprobe` 流式调用与 `derived/media-tools.json` 版本缓存、工具缺失/损坏/纯音频降级；共享 `Rational`/`TimedSamplingSpec`/`TimedSamplingPlan` 与纯函数目标生成（左闭右开、整数/有理数、目标数上限 1024）及显示区间帧映射（VFR/重复目标槽位/边缘夹取）；`previews.timed` 定时编号帧条/联络表、缓存键与 `previews.read` 重读/重建；`assets.export` `timed_frames` 模式（`shiori-export-timed` v1、`items/{index:04}/timed/frame-{o:04}.png`、清单可选 `timed_frames`、源 Blob/采样复核与取消清理）；`assets.save_as` `scope = "timed"`（默认/显式 timing、无损 PNG 文件包/FrameMap/Sequence、`derived_from` 与完整来源 `selection`/工具参数、交付清单重抽核对）；`content.inspect` 轨道与 `content.preview` `timed_timeline`；同步 `docs/DESIGN.md` v0.24、`docs/contracts/core-api.md` v0.35 与 `docs/contracts/mcp.md` 文头引用/状态（工具面不变）。`content.audition`、转写/字幕/OCR/时间片段检索与长任务检查点调度留给阶段 5.2B。

验收：新增 Core `phase5_2a` 13 项测试覆盖 v18→v19 迁移/备份负向校验/恢复懒重建、纯函数目标/映射/几何、条件 FFmpeg 短视频导入/轨道/工具版本/定时预览/导出/另存/交付核对/替换换版、纯音频/损坏/缺失工具/采样错误与定时导出/另存取消清理；既有全套件通过。`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked` 与 `node scripts/check-versions.mjs --json` 通过。媒体能力/处理器/工具版本与未验证项见实现说明、阶段 5.2 适配交付与[阶段 5.2 实测验收记录](./handbook/04-acceptance.md#阶段-52-实测验收记录2026-12-24)。

### 阶段 5.2B 时间媒体检索、字幕、转写与试听

交付范围：库 schema v20（重建 `analysis_policies`/`analysis_units`/`analysis_results`/`analysis_index_heads` 的 `task_kind` CHECK 加入 `transcription` 并保留既有数据/索引与默认策略，补入默认禁用的 manual `transcription` 策略；新增派生 `media_index_state` 并清理/恢复校验；备份 v20 校验 `media_index_state` 与 transcription 策略、恢复清空后由后台补齐索引任务）；`TaskKind::Transcription` 与 provider `capabilities`/`local_capabilities`、策略、批次、预算/并发预留、出域日志、用量与覆盖率（无向量头，切换仅 embedding）；`media_index` 长任务（侧载 SRT/WebVTT/ASS 字幕、受控 FFmpeg 内嵌字幕抽取、关键帧/均匀故事板采样与 PNG 缓存/派生输出、媒体帧 OCR/视觉向量采样角色、音频波形峰值、`media_checkpoints` 分段检查点、取消保留已完成检查点、中断/重启按源 Blob/工具/轨道摘要续跑、幂等重放与 `tool_missing`/损坏降级）；转写输入（`audio_base64`/`audio/wav`/`duration_ms`/`track_id`/`start_ms`/`end_ms`/`source_digest`）与严格 `segments`/`language` 校验、`transcript_segment` 内容单元、`ocr_frame`/`subtitle_cue` 单元与 `content.inspect` 时间线索引摘要；`content.audition`（WAV 片段、30 秒上限、8–48 kHz/1–2 声道、缓存键/派生输出/内联或引用、隐藏资产 `not_found`、无音轨/越界/工具缺失稳定错误）；`assets.search`/`find_similar` 时间定位 `timed_match(s)`（轨道/区间/帧键/命中依据/相似度）与带时间字段的 `content_locations`、媒体帧视觉检索/相似匹配、`ocr` 字段门控与隐藏资产过滤、版本/模型空间隔离；`admin.media_index.submit` 与后台缺失索引补齐；同步 `docs/DESIGN.md` v0.25、`docs/contracts/core-api.md` v0.36 与 `docs/contracts/mcp.md` 文头引用（工具面不变）。阶段 5.2 适配见下节。

验收：新增 Core `phase5_2b` 测试覆盖 v19→v20 迁移/策略保留/备份 v20 负向与恢复、合成音视频侧载字幕/两处同词对白转写/两处相似画面 OCR/画面相似/时间定位检索/试听/时间范围导出/字段与资产 ACL/替换换版隔离、媒体索引取消/重启续跑/幂等与工具缺失降级、转写本地外部计数 0/失败/超时/非法响应/覆盖率/用量/切换拒绝、长文件 30 秒分段检查点与试听上限、VFR 帧时间辅助函数；更新既有迁移/备份 schema 断言与对应测试。`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked` 与 `node scripts/check-versions.mjs --json` 通过；媒体能力/工具条件/未验证项见实现说明、阶段 5.2 适配交付与[阶段 5.2 实测验收记录](./handbook/04-acceptance.md#阶段-52-实测验收记录2026-12-24)。

### 阶段 5.2 时间媒体适配与验收交付

交付范围：MCP 工具面保持 21（档位 13/15/21）并扩展时间媒体能力——`inspect_content` 增加 `audition`（映射 `content.audition`，`structuredContent` 为 `ContentAuditionResult`、音频 base64 仅在 `structuredContent.data_base64`、文本不回显大对象）与 `inspect`/`units`/`read_unit`/`preview` 的轨道、`timed_index`、时间线/时间定位输出；`get_previews` 增加可选 `timed` 对象与 `kind = filmstrip|contact_sheet`（校验候选/序列/帧键互斥与非法 kind，映射 `previews.timed` + `previews.read`，`playback_fps` 仅作 schema 对称提示不透传，文本逐帧列出目标时刻/源 PTS/源帧键/轨道）；`export_assets` 增加 `spec.mode = "timed_frames"` 与 `spec.timed` 透传（文本追加 `mode=timed_frames timed_frames=<n>`，旧模式兼容）；`find_similar` 参考支持 `track_id`/`time_ms`（候选模式禁止）并把 Core 校验错误原样映射，文本展示参考时间与卡片 `timed_match(s)`；`search_assets` 文本卡片展示 `timed_match(s)` 与带 `track_id`/`start_ms`/`end_ms` 的 `content_locations`（不新增过滤字段/facet）；`get_job` 展示 `media_index` 阶段/检查点摘要；`get_capabilities.visible_tools` 与 stdio/HTTP 工具数保持一致。CLI 新增 `content audition`（`--output` 保存 WAV、文本只输出元数据/缓存键、`--json` 按 DTO）、`preview timed`（有理采样率/`playback_fps` 提示/条目、`--output` 保存 PNG）、`media index submit`（`--force`/`--wait`）；`content inspect/units/preview` 显示轨道、时间索引与时间定位；`search`/`find-similar` 文本展示时间命中与定位；`analysis provider/policy/preview/submit/coverage/usage` 支持 `transcription`，`switch`/`index compare` 对 `transcription` 输出稳定错误；`export create --spec` 与 `asset save-as --selection` 透传 timed 规格；`job list --kind media_index`/`get` 显示媒体索引结果。桌面端最小同步 `previews.timed`、`content.audition`、`admin.media_index.submit` 到 `methods.ts`/`ALLOWED_METHODS`/`api.ts`/`methods.test.ts`，未新增时间媒体 UI。文档更新 `docs/contracts/mcp.md` v0.30、`AGENTS.md`、`README.md`、`packaging/release/INSTALL.md`、`docs/handbook/03-full.md` 与[阶段 5.2 实测验收记录](./handbook/04-acceptance.md#阶段-52-实测验收记录2026-12-24)；`scripts/check-versions.mjs` 工具面保持 21/13/15/21。

验收：`cargo test --workspace --locked` 通过 494 项（`shiori-api` 30、`shiori-core` 327（含 `phase5_2a` 13、`phase5_2b` 13）、`shiori-cli` 30（含 `phase5_2` 2）、`shiori-desktop` 46、`shiori-mcp` 61（含 `phase5_2` 3））；`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`（工具面 21/13/15/21）、`pnpm --dir apps/desktop test`（136 项）、`pnpm --dir apps/desktop build` 与 `cargo test -p shiori-desktop --locked`（46 项）通过。MCP/CLI 条件 FFmpeg 测试在工具缺失时输出稳定 `SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable` 并跳过，`SHIORI_REQUIRE_FFMPEG_TESTS=1` 时缺失则失败；两套测试另在空 `PATH` 下验证 `tool_missing` 侧载字幕检索、`content.audition`/`preview timed` 降级与 `media index` 结果。本机工具版本、火花视频 [3.200,3.700)@24Hz 12 帧预览/导出/另存、字幕/转写/OCR/相似检索与媒体索引检查点证据见验收记录；真实外部模型、Windows/Arch/CI 与真实内嵌字幕/旋转/SAR 编码样本仍未验证。

### 0.2.0 桌面体验迭代（应用版本 0.2.0）

此处的 0.2.0 是应用版本，不是工程阶段 0.2；工程阶段 0.2 见上表“两个客户端连接同一个无界面 Core”。本迭代不改变库 schema（仍为 v14）和 MCP 工具数量（15 个，按档位可见 7/9/15；导出为只读工具）。

交付范围：

- **首次使用与本地偏好**：`WelcomeView` 提供创建新素材库、打开已有素材库、最近素材库列表与移除、自动连接/启动独立 Core；桌面壳在库外保存最近素材库、上次库/运行时目录、智能体档案与提示偏好，并在打开/创建前做路径与目录标记预检（`library.json`/空目录），不读取权威数据库或 Blob；切换素材库先停止当前 Core。
- **五视图信息架构**：素材库（素材/回收站/集合）、导入、智能体（智能体/活动与审计）、待处理（审批/任务）、设置（AI 与分析、导出与交付、数据与备份、规则、系统与诊断）。
- **受控上传导入向导**：选择或拖入文件/文件夹，经 Rust 桥接准备管理员所有上传会话并分块上传，自动检测帧结构，展示可修正的帧结构/序列草稿与底色预览，确认元数据后提交导入并跟踪任务；上传失败/过期可取消或重试。
- **连接 AI 向导**：支持本地 stdio 与桌面托管的回环 HTTP 两种方式。stdio 生成含 `shiori-mcp` 路径、素材库目录（`SHIORI_LIBRARY_DIR`，默认运行时不再暴露运行时目录；桌面连接自定义运行时 Core 时自动附加 `SHIORI_RUNTIME_DIR`）与主体 ID 的配置（不含会话令牌；适配器自行启动或复用 Core，并可在桌面未运行时保持网关接入）；HTTP 由桌面启动 `shiori-mcp http` 回环服务，返回 URL 与只读会话 Bearer 令牌并生成含 `Authorization` 头的客户端配置，可停止/刷新服务。两种方式都预设覆盖 DSH 与通用 MCP 客户端，支持复制/另存 JSON，或对文件选择器选中的标准 `mcpServers` 配置先展示合并预览（HTTP 预览隐藏令牌），确认后自动备份并合并。
- **智能体与审批待办**：按主体把会话归并为智能体卡片（本地档案显示名称/客户端预设/最近使用时间），支持档位调整、有效期刷新、会话撤销（卡片上提供明显的删除/移除入口）；手动签发令牌折叠为高级选项。审批以待处理卡片展示并按动作区分“批准并执行”与“批准，等待 AI 重试”，待审批与失败/部分任务计入侧边栏提醒徽标。
- **回收站与设置**：回收站通过管理员只读列表分页浏览并支持单选/批量恢复与冲突位置处理（保留期配置与提前清除在设置的“数据与备份”中管理）；设置按任务重分组，保留交付记录（不再登记输出根）、备份恢复、保留期、规则与系统诊断。
- **只读直接导出**：`assets.export`/`export_assets` 归为只读能力，直接接收库与运行时目录之外的绝对 `target_dir` 与可选新 `relative_dir`（默认 `shiori-export-<delivery_id>`），拒绝符号链接、文件系统根、路径穿越、与库/运行时目录重叠及覆盖既有目标；保留异步任务、全有或全无原子发布、版本化清单、交付记录、崩溃恢复与 GC；移除输出根实体/API/审批动作与会话输出范围（历史数据库表与列保留以兼容 v14，不再有公开语义）。
- **Core 补充**：`admin.upload_session.create` 的 `session_id` 可选（省略创建 admin 所有上传会话，供管理通道导入/检测/替换；数据会话仍只能使用绑定自身会话）；新增 `admin.trash.list`；data 会话成功鉴权后节流更新 `last_used_at`（约 60 秒一次，不写审计/事件）。

验收条件：

- 桌面端用户任务流程可在首次使用、导入、连接 AI、智能体授权、审批处理、回收站恢复和设置诊断之间完整走通；界面不复制领域规则，不读取权威数据库/Blob。
- 既有 Core 权限、字段策略、受控上传一次性消耗、审批绑定/一次性消耗与活跃-only 检索语义不变；库 schema 保持 v14，MCP 15 工具与档位 7/9/15 不变。
- 前端单元测试（132 项）、桌面 Rust 桥接测试（46 项）、workspace 测试（364 项，含只读直接导出路径校验与 MCP 库目录自动启动/复用 Core、拒绝其他库、资源读取拒绝、固定 token 跨库、自定义运行时覆盖与 HTTP 启动失败校验）、`fmt`/`clippy`、前端构建与版本对齐检查通过；本地 Linux 实测结果、未验证平台与原生交互限制见[0.2.0 桌面体验迭代验收记录](./handbook/04-acceptance.md#020-桌面体验迭代验收记录2026-12-22)。

## 4. 架构验收条件

1. **单权威**：在代码权限和运行时验证上都只有 Core 可以修改权威库；MCP/UI 适配器不读写权威数据库或 Blob（库目录优先启动时仅读取 `library.json` 标记核对库身份，MCP 启动的 Core 仍独立运行并执行全部权限校验）。
2. **无 UI 依赖**：关闭 UI 后，已有 AI 会话仍能搜索、预览、读写；MCP 适配器可独立重启。
3. **多会话并发**：同一 Core 同时连接多个本地 AI 会话时，工具可见性、任务、配额和凭证互不串扰；一个会话撤销或换档不影响其他会话；并发写不丢失更新。
4. **权限闭环**：隐藏工具、旧工具列表、直接资源 URL、预览代理和批量请求都经过 Core 的档位、范围、字段策略和资源状态检查。
5. **版本闭环**：内容或帧结构变化产生新版本；旧版本和旧帧引用仍可复现；引用释放前不物理删除内容。
6. **一致性**：并发写有明确的冲突语义；幂等重试不产生重复结果；元数据、审计和 outbox 同事务；删除/权限调整立即影响查询结果。
7. **帧语义**：顺序、空帧和帧数显式保存；切分和预览不重采样源像素。
8. **检索闭环**：已删除、已移出范围或版本已替换的素材不会作为当前结果返回；候选结果能解释命中依据；评估集和真实任务调用次数可重复测量。
9. **扩展边界**：视频、音频、3D、Spine/Live2D 等首版未实现的类型，通过类型注册、文件包和派生能力接入，复用 Asset/Version/Blob、权限和 MCP 工具主结构。
10. **允许在入库后安排分析**。新库按默认配置导入素材时，Core 的外部模型调用次数为零。历史素材可按批补算或通过 MCP 补写。用量与并发可核对，暂停后可续跑，改动描述只更新受影响的索引。正式字段、建议和向量分别统计。[验收用例](./handbook/04-acceptance.md#延后分析与批量补标)

## 5. v1 暂缓能力与交付阶段

| 能力 | v1 处理 | 已保留的基础 | 后续接入点 |
|---|---|---|---|
| 会话候选集 | 阶段 4.1 已实现：Core 管理会话内有序引用，跨检索、预览、详情和写回复用 | 资产、版本、帧引用和会话隔离 | 后续可继续扩展候选集 UI 与跨库引用 |
| 参考帧相似检索（`find_similar`） | 阶段 4.1 已实现：参考资产/帧/候选集项的视觉相似检索 | 版本绑定的向量索引 | 多库/远程环境复用同一查询语义 |
| 具体权利/合规字段 | 阶段 4.3 已实现：7 个可区分已知/未知的权利字段、修订/补录/回退、独立访问规则与 v17 迁移 | 字段策略、来源、修订与审计 | 权利读取 `get_rights`、搜索/facet 权利过滤与 CLI 管理命令已接入；桌面仅白名单/薄包装，权利与访问规则 UI 后续接入。系统不提供自动合规裁决 |

画面文字 OCR 与长序列语义分段已在阶段 1.3 实现，不属于暂缓能力。

## 6. 关键设计基础索引

从第一个使用相应数据的阶段起，以下约束都要有回归用例。

| 基础 | 设计书位置 | 实现约束 |
|---|---|---|
| 资产身份与版本模型 | §4.2、§5 | Asset 身份稳定；内容或帧结构变化产生新 Version；旧版本和旧引用可复现 |
| 权威边界 | §3 | Core 是唯一写者；适配器不直接打开权威数据库或内容仓库 |
| 三档权限语义 | §6.1–§6.2 | 三档包含关系；内容写按操作效果定义；字段级写入策略独立于档位 |
| 内容寻址存储 | §4.2、§4.6 | Blob 不可变；按内容哈希去重；物理清除受引用和保留期限约束 |
| 单一元数据模型 | §4.3 | 一套权威元数据模型；字段级来源与修订历史；旧契约迁移后退出 |
| 帧级视觉向量 | §8.3、§8.8 | 按策略为指定版本的帧建索引。历史素材可从原始文件和帧映射补算，参考帧检索复用有效索引 |

## 7. 完整交付判定

以设计书 v0.26 的功能、本文第 5 节和后续经设计书确认的细化要求为验收范围。涉及产品行为、权限、数据模型和 MCP 变化的阶段先更新设计书，再落接口契约、实现与测试。格式适配按设计书列举的格式族逐个登记实际支持的版本、样本和测试结果。

每个交付点都要能在新环境复现前序能力。阶段 7 汇总设计覆盖表、工具实测、各格式往返样本、检索评估、迁移恢复报告与可安装产物。缺少证据的条目继续保留在对应阶段的待办中，全部通过后签收完整版。详见[验收手册](./handbook/04-acceptance.md)。

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.27 | 2026-12-24 | 阶段 5.2 时间媒体 Core/API/契约与 MCP/CLI/桌面适配及验收完成（设计依据 v0.26）：库 schema v20（分析实体 CHECK 加入 `transcription` 并保留既有行/索引/默认策略，新增 `media_index_state`，备份 v20 校验与恢复清空）；`media_index` 分段检查点长任务（侧载/内嵌字幕、故事板帧 PNG/OCR/视觉采样、音频波形、取消/重启续跑/幂等/工具缺失降级）；转写任务（30 秒音频分块 WAV、provider 协议严格校验、内容单元/覆盖率/预算/并发/局部性/出域）；`ocr_frame`/`transcript_segment`/`subtitle_cue` 内容单元与 `content.audition`；`assets.search` `timed_match(s)`/时间 `content_locations`、`assets.find_similar` 时间参考与帧命中、媒体帧视觉检索/版本隔离、ACL 字段门控；`admin.media_index.submit` 与后台补齐；同步设计书 v0.26、Core API v0.36 与 MCP 文头引用；新增 Core `phase5_2b` 测试并更新既有迁移/备份 schema 断言；阶段 5.2 适配与验收已完成：MCP v0.30 工具面保持 21/13/15/21（`inspect_content` 试听与时间线、`get_previews` 定时预览、`export_assets` `timed_frames`、`find_similar` 时间参考、`search_assets` 时间定位文本、`get_job` `media_index`）、CLI `content audition`/`preview timed`/`media index submit`/`transcription` 支持与 timed 导出另存透传、桌面白名单/薄包装同步、新增 MCP `phase5_2` 3 项与 CLI `phase5_2` 2 项测试（FFmpeg 条件跳过与空 `PATH` `tool_missing`），workspace 494 项、版本检查工具面 21/13/15/21、前端 136 项与构建通过；验收记录见验收手册 v0.21；同步设计书 v0.26、MCP v0.30。 |
| v0.26 | 2026-12-23 | 阶段 5.2A 时间媒体与采样交付 Core/API/契约实现（设计依据 v0.24）：库 schema v19（`timed_media` 支持状态、`timed_tracks`/`media_frames`/`media_checkpoints`、`content_units` 时间列、备份校验/恢复清空懒重建）；`timed_media` 格式注册与原始文件包导入/轨道探测、受控 `ffprobe`/`ffmpeg` 流式调用与工具版本缓存（`derived/media-tools.json`）、工具缺失/损坏/纯音频降级；共享有理数左闭右开采样计划与显示区间帧映射、显示几何/旋转/SAR；`previews.timed` 定时编号帧条/联络表与缓存重建；`assets.export` `timed_frames`（`shiori-export-timed` v1、清单可选 `timed_frames`、源 Blob/采样复核）；`assets.save_as` `scope = "timed"` 序列帧交付（默认/显式 timing、无损 PNG 文件包/FrameMap/Sequence、`derived_from`/完整来源选择、交付清单重抽核对）；`content.inspect` 轨道与 `content.preview` `timed_timeline`；同步设计书 v0.24、Core API v0.35 与 MCP 文档引用；新增 Core `phase5_2a` 6 项测试并更新既有迁移/备份 schema 断言（workspace 459 项、版本检查 37 项通过）。`content.audition`/转写/字幕/OCR/时间片段检索/长任务检查点留待 5.2B；MCP/CLI/桌面适配留待后续任务。 |
| v0.25 | 2026-12-23 | 阶段 5.1 格式适配 Core/API/契约实现（设计依据 v0.23）：库 schema v18 增加 `asset_classes` 注册表并重建 `assets` 外键、`version_file_refs.relative_path`、`content_profiles`/`content_units`、`search_documents.content_json`；新增资产类别与文件角色、`FrameStructureMode::None`、非 PNG 文件包导入/替换/检测与内容解析（Aseprite/TexturePacker/LibGDX/Spine、Godot/Unity、文本/表格/字幕/HTML/SVG/PDF/ZIP/opaque）、能力矩阵与 `content.formats/inspect/units/read_unit/preview`、搜索 `content_locations` 与格式过滤/facet、源包导出 `shiori-export-package` 与清单可选字段、非帧 `save_as`/frames 导出拒绝、v18 备份校验与恢复清空懒重建、索引重建内容修复；同步设计书 v0.23、Core API v0.34 与 MCP v0.26 引用；新增 Core `phase5_1` 11 项测试，更新既有迁移/备份测试与 CLI/MCP 受新分类影响的断言；MCP 工具面/CLI/桌面适配与验收（MCP 契约 v0.27：工具面 20→21、档位 13/15/21、新增 `inspect_content` 与格式过滤/定位；CLI `content formats/inspect/units/read-unit/preview` 与非 PNG 导入测试；桌面白名单/薄包装与白名单测试；`scripts` 工具面计数 21/13/15/21；新增 CLI/MCP `phase5_1` 测试，workspace 453 项、版本检查 37 项、前端 135 项通过；验收记录见[阶段 5.1 实测验收记录](./handbook/04-acceptance.md#阶段-51-实测验收记录2026-12-23)）已完成。 |
| v0.24 | 2026-12-23 | 阶段 4.3 权利事实与独立读取访问控制实现：库 schema v17 新增 `asset_rights`、`asset_rights_history`、`access_rules` 与 `settings.access_generation`（迁移为既有资产种入未知权利与种子历史，新资产统一种子，备份校验/恢复覆盖并保留权威权利与规则）；新增 `assets.rights.get`、`admin.rights.get`/`revise`/`backfill`/`revert` 与 `admin.access.rule.get`/`list`/`set`/`delete`，搜索/facet 增加权利过滤与显式权利 facet，独立访问规则按主体覆盖资源（`all`/`asset_ids`/`placement_prefix`）、固定字段域（元数据/权利/集合/机器建议/OCR）与集合可见范围并全路径过滤检索、详情/历史/来源、预览与缓存、内容、集合、覆盖率、事件、任务、交付/导出与写边界；MCP 契约 v0.25 工具面 19→20，新增只读 `get_rights` 与搜索/facet 权利过滤，档位 12/14/20，stdio/HTTP 与 `get_capabilities`/instructions 同步；CLI 新增 `rights get/revise/backfill/revert` 与 `access-rule list/get/set/delete`，`search --filters` 透传权利过滤；桌面端 `methods.ts`/`src-tauri/src/lib.rs`/`api.ts` 同步权利与访问规则白名单及薄包装（未新增 UI）；同步设计书 v0.22、Core API v0.33 与验收手册 v0.19；新增 Core `phase4_3` 10 项、CLI `phase4_3` 2 项与 MCP `phase4_3` 3 项测试（workspace 425 项、版本检查 37 项、前端 134 项通过），验收记录见[阶段 4.3 实测验收记录](./handbook/04-acceptance.md#阶段-43-实测验收记录2026-12-23)。 |
| v0.23 | 2026-12-23 | 阶段 4.2 Core/API/契约实现：schema v16 为 `analysis_providers` 增加部署类型/本地能力/共享图文空间标记，`analysis_units` 增加 `provider_pinned`，`analysis_usage` 与 `analysis_outbound_log` 增加 `external` 标志，活跃/排队唯一索引纳入提供方身份与固定标记，并新增 `analysis_index_heads`（任务活跃/上一代索引头、代次、空间与切换任务）；新增 `admin.analysis.capabilities`、`admin.analysis.switch.preview/submit/activate/rollback`、`admin.analysis.index.status` 与 `admin.analysis.index.compare`，扩展 `admin.analysis.provider.set`/`list`、`analysis.coverage`/检索覆盖可选索引头字段、`admin.analysis.usage` 外部/本地与按提供方汇总；固定单元调度隔离、取消/恢复/重试、`provider_changed` 失败与冻结样本比较；同步设计书 v0.21、Core API v0.32 与 MCP 文档引用 v0.23；CLI 扩展 `analysis provider set`（`--deployment`/`--local-capability`/`--shared-image-text-space`）并新增 `analysis capabilities`、`analysis switch preview/submit/activate/rollback` 与 `analysis index status/compare` 命令；新增 Core `phase4_2` 18 项与 CLI `phase4_2` 4 项测试（workspace 410 项、版本检查 37 项通过），验收记录见[阶段 4.2 实测验收记录](./handbook/04-acceptance.md#阶段-42-实测验收记录2026-12-23)；MCP 工具面保持 19 个/档位 11/13/19，桌面新方法桥接与 UI 未同步。 |
| v0.22 | 2026-12-23 | 阶段 4.1 连续选材与任务控制实现：schema v15 新增会话候选集（`candidate_sets`、`candidate_items`）、任务历史（`job_history`）与 `jobs` 取消请求列；新增 `session.capabilities`、`candidates.create/get/update/delete/list/preview/update_metadata`、`assets.find_similar` 与 `jobs.cancel`；候选集捕获版本/修订/序列/帧并返回解析状态与写回前复核，相似检索复用视觉索引/过滤/近似副本/编号预览，任务取消区分排队中/执行中/终态并记录任务历史，分析任务协作取消在途调用结算；同步设计书 v0.20、Core API v0.31 与 MCP v0.23，库 schema 升级至 v15；MCP 工具面扩展为 19 个（11/13/19），新增 `find_similar`、`manage_candidates`、`cancel_job`、`get_capabilities` 及 `get_assets`/`get_previews`/`update_metadata` 候选引用模式；CLI 增加 `capabilities`、`candidate`、`find-similar` 与 `job cancel` 命令；桌面管理通道白名单与薄 API 包装同步；新增 `crates/shiori-core/tests/phase4_1.rs`、`crates/shiori-mcp/tests/phase4_1.rs` 与 `crates/shiori-cli/tests/phase4_1.rs` 覆盖迁移、候选集、相似检索、能力查询、任务取消/历史与双传输工具矩阵；更新 `scripts/check-versions.mjs` 工具面计数、测试 fixture schema v15 与验收文档。 |
| v0.21 | 2026-12-22 | 只读直接导出与 0.2.0 迭代收尾：`assets.export`/`export_assets` 改为只读能力，移除输出根登记/授权/会话输出范围与对应审批动作，调用方直接指定库与运行时目录之外的绝对目标目录（可选新相对子目录）并保留路径安全校验、原子发布、版本化清单与交付记录；库 schema 保持 v14，历史输出根表/列保留但无公开语义；MCP 15 工具档位变为 7/9/15；桌面端移除输出根管理、导出目录授权与连接向导中的输出根字段，交付记录与直接目标导出面板改展示 `target_path`；同步设计书 v0.19、Core API v0.30 与 MCP v0.22，更新测试计数。 |
| v0.20 | 2026-12-22 | MCP 库目录优先启动：`shiori-mcp` 支持 `SHIORI_LIBRARY_DIR`/`--library`（stdio 与 HTTP），按默认/显式运行时目录核对 `library.json` 库身份并在 Core 未运行时启动/复用独立 Core；所有工具/资源读取前核验库身份，自动会话缓存仅在核验通过后写入，固定 token 跨库返回 `unauthenticated`；已启动 Core 不因适配器校验失败被停止；桌面生成 stdio 配置在默认运行时只给素材库目录、自定义运行时附加 `SHIORI_RUNTIME_DIR`；补充 `core_launch`、库身份校验、缓存区分与新增测试；同步设计书 v0.18、Core API v0.29 与 MCP v0.21；更新测试计数（workspace 365、前端 136、桌面 Rust 46）；库 schema 与 MCP 工具面不变。 |
| v0.19 | 2026-12-22 | 0.2.0 桌面体验迭代（应用版本 0.2.0，库 schema 仍为 v14）：同步设计书 v0.17、Core API v0.28 与 MCP v0.20；补充桌面首次使用/本地偏好、五视图信息架构、受控上传导入向导、DSH/通用 MCP 连接配置与备份合并、按主体归并的智能体与权限、审批待处理卡片/提醒徽标、回收站浏览恢复与设置诊断；记录 Core 补充（admin 所有上传会话、`admin.trash.list`、节流 `last_used_at`）、桌面托管回环 HTTP MCP 服务与连接向导，更新桌面桥接命令与前端 135 项/桌面 Rust 46 项测试说明及本地 Linux 验证和待验证项。 |
| v0.18 | 2026-12-21 | 0.1.1 会话与体验迭代：同步设计书 v0.16、Core API v0.27 与 MCP v0.20；data 通道 `session.open` 自助只读会话与无限制有效期（`ttl_seconds = 0`、`never_expires`），MCP 无令牌自动只读会话缓存与 HTTP 自动会话 ready-file 令牌；桌面默认宽度 900、侧边栏/管理页标签与表单/表格响应式布局修复。库 schema 保持 v14。 |
| v0.17 | 2026-12-20 | 同步最终本地验收状态：引用 Core API v0.23（契约同步更新版本引用），更新阶段 3.2/3.3 实测记录与发布记录链接；补充桌面端 `ConnectionGate`/`StatusView` 受控启动/停止/重启独立 Core（同目录 `shiori-core`、`SHIORI_CORE_BIN` 调试覆盖、`admin.shutdown`）、`pnpm --dir apps/desktop test` 与 `cargo test -p shiori-desktop --locked` 测试约定；补充 `--verify` 接受归档文件或包含唯一归档的目录、`rebuild-index --wait` 仅等待派生相关任务、备份/恢复暂存保护与崩溃恢复、Windows GNU 静态检查与未验证平台项。 |
| v0.16 | 2026-12-19 | 同步阶段 3.2/3.3 实现完成状态：顶部状态更新为 0.1–3.3 已实现（库 schema v14，Core API v0.22、MCP v0.17），§3 增加阶段 3.2/3.3 验收记录链接与状态备注；§1 发布工件与冒烟补充 `scripts/check-versions.mjs`、`package-release.mjs`、`release-smoke.mjs`、`INSTALL.md` 与 `docs/release/v1.md`；§1.3 CLI 运维命令按实际参数补充兼容别名（`--dest`、`--from`、`--to`、`--expected-sha256`）、幂等键、`--timeout-seconds`、`core restart/upgrade` 选项与发布脚本入口；桌面端管理能力按实际界面更新。 |
| v0.15 | 2026-12-19 | 阶段 3.2/3.3 契约与发布约定：技术基线补充 MCP 回环 HTTP、release 工件与干净环境冒烟（Linux tar.gz/Windows zip、`RELEASE.json`、`SHA256SUMS`、Arch `.pkg.tar.zst`）、版本对齐、备份恢复与迁移中断/旧 Core 退出码 4；新增 §1.3 CLI 运维命令约定（输出根、导出/交付、另存、审批、备份恢复、索引重建、任务诊断、core restart/upgrade 与退出码）；交付范围补充审批、受控导出/另存、备份恢复、HTTP MCP 与发布工件；状态同步为 3.2/3.3 契约已定稿、待实现。 |
| v0.14 | 2026-12-19 | 同步阶段 2/3.1 验收修复与状态说明（库 schema v13、Core API v0.20、MCP v0.15）。 |
