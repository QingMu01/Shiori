<h1 align="center">
  <img src="brand/shiori-wordmark.svg" width="320" alt="Shiori" />
</h1>

Shiori 是一个面向 AI 的本地资产库：把资产的事实、内容、版本与权限集中在单一 Core 进程，AI 通过 MCP 检索和操作资产，人类通过桌面 UI 创建/打开素材库、导入素材、连接 AI、授权智能体并处理审批待办。

> **当前状态（2026-12-30，应用版本 0.4.0）**：完整版阶段 0.1–3.3 与 4.1–4.3、5.1–5.3、6.1–6.3、7 已实现并完成本地 Linux 自动验收；0.4.0 多库工作区与控制层迭代已实现并完成 2026-12-30 本地自动验收（库 schema 保持 v23；Hub 状态 schema v2；MCP 工具表保持 21 个、档位可见 13/15/21，工作区模式只读 13 个；Core API v0.53、MCP v0.44、设计书 v0.42、实现与交付计划 v0.40、验收记录 v0.34）。0.3.1 优化迭代提升 MCP `_meta` 传输兼容、worker/检索快照/预览读取性能与桌面缩略图懒加载，并补充中文停用词、`category` 精确过滤/显式 facet、集合结果 `name`、内联预览计数与 `frame_selector = representative`（`category` 词法索引延后）。0.4.0 在 `shiori-hub` 增加库级工作区控制层（`workspace_list/get/create/update/delete/status`、状态 v2 与 v1 迁移、`library_remove` 引用保护、共享工作区检索与 `open_data_only_session`），CLI 新增 `shiori workspace`，MCP 新增只读工作区模式（13 只读工具、可选 `library` 与 `search_assets.libraries`、限定资源 URI、独立 HTTP Bearer），桌面端提供工作区/Hub 库注册管理与多 Core 监督控制台、按活动库上下文隔离与工作区只读连接向导；单库模式行为保持不变。本地验证 workspace 709 项（`shiori-api` 31、`shiori-core` 430、`shiori-cli` 66、`shiori-desktop` 67、`shiori-hub` 22、`shiori-mcp` 86、`shiori-testkit` 7）、严格外部工具模式 709 项 0 跳过、前端 198 项与构建、桌面 Rust 67 项、版本检查 39 项、布局检查 321 文件/562 函数/0 errors、Tauri debug `--no-bundle` 构建通过；详见[0.4.0 多库工作区与控制层验收记录](docs/handbook/04-acceptance.md#040-多库工作区与控制层验收记录2026-12-30)、[0.3.1 优化迭代验收记录](docs/handbook/04-acceptance.md#031-优化迭代验收记录2026-12-26)、[阶段 7 联合验收记录](docs/handbook/04-acceptance.md#阶段-7-联合验收记录2026-12-24)与[设计覆盖表](docs/handbook/04-acceptance.md#设计覆盖表)。未验证项（Windows 原生构建/运行、Arch 实机 makepkg/pacman、GitHub Actions 实跑、真实原生 GUI 手工走查/无 Vue 挂载与 E2E、真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实跨主机/TLS 终止代理、发布版桌面二进制与完整版/0.4.0 release profile 工件重建）不得视为已验证；0.4.0 已知限制：工作区 MCP 远程 TCP 不支持/不自动启动、桌面多库同时使用需各库独立 runtime、无跨库待办汇总、工作区 MCP/桌面默认 Hub 租户 `default`（其他租户经 CLI `--tenant`）。

## 完整版概览

- **连续选材与任务控制**（4.1）：会话候选集（捕获版本/修订/序列/帧、解析状态、按捕获引用预览与受策略写回）、参考帧相似检索 `find_similar`、会话能力查询、任务取消与历史。
- **模型切换与索引代次**（4.2）：外部/本地/混合部署与任务局部性、外部/本地用量与出域日志、索引头/代次/回滚、切换预演/固定批次/激活/回滚、冻结样本比较。
- **权利事实与独立访问控制**（4.3）：7 个可按字段区分已知/未知的权利字段、修订/补录/回退历史与来源、按主体绑定资源/字段/集合的读取规则及全路径过滤。
- **格式适配与内容定位**（5.1）：资产类别注册表、不可变文件包与文件角色、Aseprite/TexturePacker/LibGDX/Spine 图集、Godot/Unity 描述、文本/表格/字幕/HTML/SVG/PDF/ZIP 解析与带定位符的内容单元、受控预览与导出。
- **视频与音频**（5.2）：`timed_media` 导入与受控 FFmpeg/ffprobe 探测、共享有理采样计划、定时预览/导出/另存、`media_index` 检查点长任务、侧载/内嵌字幕、转写、帧 OCR/画面相似检索、`content.audition` 与时间定位。
- **模型与骨骼动画**（5.3）：glTF/GLB/OBJ、Spine 3.8/4.x、Live2D model3 文件包解析与内容单元、内置确定性渲染器与降级、模型过滤/facet、换版/历史/导出复验。
- **多库协调**（6.1）：独立 `shiori-hub` 协调器、库注册/探测/离线覆盖、跨库 RRF 合并与内容指纹去重/索引代次游标/路由读取、自包含跨库移动包与 `plan/commit/resume` 中断恢复。
- **远程部署与多租户**（6.2）：环回 TCP 数据/管理入口与显式非环回开关、租户归属/配额/跨租户隔离、主机接管 `library failover` 与单租户恢复、独立只读检索服务 `shiori-search`（词法候选始终经 Core 复核并自动降级）。
- **实时协作**（6.3）：`events.watch` 长轮询与 `stream_epoch`/缺口检测/操作人差异、元数据三方合并 `assets.merge_metadata`、播放语义合并 `assets.merge_frame_structure`、`conflict_decisions` 决定记录与备份恢复代次递增。
- **联合验收**（7）：MVP/v1 历史样本库升级、旧任务复跑、空环境与升级环境的跨库/跨媒体/多租户/模型切换/重启恢复/事件重连/备份恢复/Hub failover 联合流程，见[阶段 7 联合验收记录](docs/handbook/04-acceptance.md#阶段-7-联合验收记录2026-12-24)。
- **多库工作区与控制层**（0.4.0）：Hub 状态 schema v2 的库级工作区（`libraries`/`default_library`、v1 迁移与旧版拒绝）、CLI `shiori workspace`、工作区模式只读 MCP（固定 13 只读工具、纯 data 自动只读会话、`library`/`libraries` 选择器、多库 RRF/去重/覆盖/游标、限定资源 URI、独立 HTTP Bearer）与桌面工作区/Hub 库注册/多 Core 监督控制台（独立库锁、按 `library_id` 路由、偏好 v2、按活动库隔离、连接向导工作区只读配置）。

## 设计重点

- **单一权威**：只有 Core 修改权威状态（元数据、版本、内容、权限、审计）；UI、MCP、CLI 和 Worker 都通过 Core 工作。
- **三档能力**：`read_only`、`metadata_write`、`full_content_write`，按操作效果划分权限；帧结构、FPS、位置等改动属于内容写。
- **AI 优先**：MCP 是一等入口；UI 负责监督、授权、校验和例外处理，不是 AI 运行的前提。
- **内容不可变、元数据可审计**：内容和结构变化产生新版本，旧版本可复现；删除默认进入保留 7 天的回收站。
- **帧序列模型**：`FrameMap` 与 `Sequence` 描述网格、显式图集和多文件序列；帧是版本化视图，不物理拆分源图。
- **格式适配与内容定位**：PNG 之外的图集/引擎描述（Aseprite、TexturePacker、LibGDX、Spine、Godot、Unity）与文档/表格/字幕（文本、Markdown、CSV/TSV、SRT/WebVTT/ASS、HTML、SVG、PDF、ZIP）以文件包保存为不可变版本，解析为可重建的内容 profile 与带稳定定位符（页、段落、单元格、cue 时间、归档条目、HTML/SVG 静态元素）的内容单元；`content.*` 查询提供格式能力与外部工具版本、解析/预览状态、单元分页、字符范围读取与受控预览，HTML/SVG 只输出静态文本、不执行或返回脚本；搜索支持 `format_id`/`format_subtype` 过滤并返回 `content_locations` 多处定位，PDF/ZIP 缺外部工具时以 `tool_missing` 降级且源文件仍可读取与导出。
- **时间媒体与 FFmpeg**：视频/音频容器以不可变文件包保存为 `timed_media`，由受控 `ffprobe`/`ffmpeg` 探测轨道、时间基、显示几何与逐帧时间戳；共享有理数采样计划驱动定时帧条/联络表预览、`timed_frames` 导出与序列帧另存（`frame_sequence` + FileRefs/FrameMap/Sequence/`derived_from`）；`media_index` 任务索引侧载/内嵌字幕与故事板帧，支持 OCR、转写与画面相似检索、受控 WAV 试听 `content.audition` 及起止时间定位（`timed_match`/`content_locations`）；工具缺失/损坏/纯音频/静音以 `tool_missing`/`no_video_track` 降级且源文件仍可读可导出。
- **模型与骨骼动画**：3D glTF/GLB 与 OBJ/MTL、Spine 3.8/4.x 骨架+图集包与 Live2D model3 包以不可变文件包保存为 `model`，独立二进制模型包（`spine_skel`/`moc3`/`fbx`/`blend`）只做识别与头部报告；解析为可重建的模型摘要与 `model_*`/`spine_*`/`live2d_*` 内容单元，内置确定性渲染器（`shiori-model-raster`/`shiori-spine-collage`/`shiori-live2d-sheet`）提供多视图/皮肤/动作/贴图页预览，渲染器禁用时以 `shiori-texture-thumb` 降级并保留源文件可读可导出；搜索支持 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group` 过滤与显式 facet，`content.*`/`previews.model` 可按版本复验换版、历史与导出包。
- **独立只读检索服务**：可选 `shiori-search` 进程只读取 Core 物化的派生快照（`<library>/derived/search_service/snapshot.json` schema v2，私有原子写，按字段分段并含 OCR 内容单元），在 Core 给定的可见候选 `(asset_id, version_id)`、当前版本/索引代次与逐候选可读字段掩码内按 Core 准备的词项/短语/别名因子与字面文件名规则计算词法候选；仅监听字面量环回地址、单行 NDJSON、请求级总时限/写超时/并发限额与稳定错误，解析/归一化索引按文件指纹锁外缓存，不打开 `catalog.db`/Blob/其他派生文件。Core 以 `admin.search_service.get/set/sync` 配置/同步并复核响应（库标识/代次/候选范围/当前版本/ACL/字段/OCR/词项/计数与截断一致性），快照写前检查文档/字节上限并缓存指纹/SHA/代次；服务不可达/超时/坏协议/非法或超大响应/截断/复核不一致/非环回开关关闭/持续陈旧时自动降级进程内词法路径并在 `retrieval.search_service`/`notes` 说明；默认关闭，关闭时行为不变。
- **远程部署与多租户**：每个租户使用专属库、Core、运行时与备份；Core 可选启用环回 TCP 数据/管理监听（实际地址写入运行时 `data.tcp`/`admin.tcp`，默认仅字面量环回，非环回须显式 `SHIORI_ALLOW_REMOTE_BIND=1` 且置于 TLS 终止代理或 SSH 隧道之后，Core 不内置 TLS），`admin.tenant.get/set` 记录库租户归属并由 Hub 校验/配额约束（`max_libraries`/`max_transfer_bytes`）。Hub 所有库、检索、路由与跨库移动操作按租户过滤，跨租户引用不可见/返回 `out_of_scope`；库注册可经 TCP 地址或运行时描述符与 env/文件/默认令牌来源连接，令牌值不落状态/日志/输出。`library failover` 在确认旧 Core 优雅停止并释放写权后验证新 Core 的库标识/租户/schema 并原子更新注册，支持备份恢复到新路径后的主机接管。
- **多库与跨库移动**：每个素材库由独立权威 Core 拥有；独立协调器 `shiori-hub` 只保存库注册表、传输进度与协调审计并通过 Core API 工作。跨库检索由各库在自身权限与生命周期范围内召回，按库排名 RRF 合并（`weight/(60+rank)`，不比较不同模型空间的原始分数）、按 FileRef 内容指纹去重、使用绑定各库索引代次的分页游标，并在结果卡保留库归属以便预览/内容读取路由回原库；离线库在覆盖率中说明且不影响其他在线库。跨库移动采用自包含文件包与 export/import/finalize/status 回执：先校验摘要/Blob/引用并原子发布，目标库接收并校验后才将源资产移入回收站（保留版本与恢复），支持位置覆盖、目标冲突与 `source_changed` 保护，协调器 `plan/commit/resume` 在步骤间中断或状态未保存时按两端回执恢复。
- **多库工作区与控制层（0.4.0）**：工作区是 `shiori-hub` 中的库级 allowlist 与默认库（不是第二权威，也不是安全 ACL）；每库仍由独立 Core 执行权限/生命周期/过滤。工作区只读 MCP 固定 13 个只读工具、仅用本地 data 通道自动只读会话（不读 admin token/`SHIORI_SESSION_TOKEN`），按需启动本地 Core（退出不停止），远程 TCP 库不支持；`library`/`libraries`、工作区资源 URI 与独立进程级 HTTP Bearer 保持单库模式兼容，桌面多 Core 监督与按活动库上下文隔离。
- **面向 AI 的检索**：结构化过滤、词法检索、文本与视觉向量、帧级索引和渐进式预览相结合；模型输出只进入可重建的派生层。
- **模型切换与索引代次**：提供方声明外部、本地或混合部署及本地任务能力；切换查询使用的索引代次前可预演重建范围、提交固定目标批次、比较冻结样本并回滚到上一代或策略解析，权威资产与旧空间数据保留。
- **权利事实与独立读取访问控制**：每个资产保存可区分已知/未知的来源凭据、许可范围、适用期限、负责主体、复核状态与备注，修订、仅补未知补录与按历史回退只经受保护的管理通道并保留历史与来源；访问规则按主体绑定资源、字段与集合可见范围，无规则主体保持全库读取，配置规则后默认拒绝、`allow` 并集、`deny` 优先，在检索、详情、预览、内容、集合、导出、任务与事件全路径生效，与元数据写策略和三档能力相互独立。
- **受控交付**：导入只接受受控上传或白名单根目录；导出是只读交付能力，直接把新目录原子发布到调用指定的库与运行时目录之外的绝对目标，不覆盖既有目标，并记录版本化清单与交付记录。
- **桌面流程**：面向普通用户的桌面端覆盖创建/打开素材库、受控上传导入与切分确认、连接 AI 与智能体授权、待处理审批与任务、回收站恢复和设置诊断；0.4.0 增加工作区（Welcome 入口/管理、主界面工作区与活动库切换器、设置“工作区与库”）、Hub 库注册与多 Core 监督、按活动库上下文隔离的缓存/事件/导入/待办审批与工作区只读连接向导；窗口关闭后 Core 与后台任务继续运行。
- **人工审批与可恢复性**：超出授权或策略阈值的操作需要绑定参数的人工审批；版本、回收站、备份与恢复覆盖完整生命周期。
- **实时协作与冲突处理**：`events.watch` 在单请求内长轮询增量事件（操作人 `actor`、元数据变更字段与修订差异、`stream_epoch`/缺口检测、隐藏事件推进游标）；断线重连按 `after_seq` 重试并按 `seq` 去重，`gap` 或 `stream_epoch` 变化（库恢复后递增）时失效并重读视图。元数据使用基线修订三方合并（`assets.merge_metadata`：local/current/manual 选择、人工值校验、字段策略与人工值保护、未解决返回 `needs_resolution` 且不写权威、`dry_run` 与幂等），播放语义使用历史版本基线合并（`assets.merge_frame_structure`：`stale_version` 冲突返回当前版本摘要、规范化后创建不可变新版本）；每次实际合并写入 `conflict_decisions`（`admin.conflict_decisions.list` 可分页查询）并记录审计与事件。

## 安装与二进制

完整版组件包括：

- `shiori-core`：常驻权威 Core（含可选独立只读检索服务 `shiori-search` 二进制，归属 `crates/shiori-core`）。
- `shiori-search`：可选只读检索服务，仅监听字面量环回地址、只读 Core 物化的派生快照，默认关闭（见下文）。
- `shiori`：管理/脚本 CLI，内置多库协调器 `shiori-hub` 库（不单独发布二进制）。
- `shiori-mcp`：独立 MCP 适配器（stdio 与鉴权回环 HTTP，21 个工具、档位 13/15/21）。
- `shiori-desktop`：Tauri 2 桌面应用。

从源码构建需要 Rust、Node.js、pnpm 与 Tauri 平台依赖（见“开发”）。发布工件（Linux `tar.gz`、Windows `zip`、Arch `.pkg.tar.zst`）由 `scripts/package-release.mjs`/`scripts/package-arch.mjs` 生成，包含 `shiori-core`、`shiori-search`、`shiori`、`shiori-mcp`、`shiori-desktop`、`INSTALL.md`、`RELEASE.json` 与 `SHA256SUMS`；安装、升级、备份恢复与 MCP 配置详见 [包装与安装说明](packaging/release/INSTALL.md)。完整版本地验收与 0.3.0 复验已通过，0.3.0 Linux debug 工件已完成打包校验与首搜冒烟，但完整版 release profile 工件尚未重建；0.3.0 预发布与 0.3.1 优化迭代的变化与验证结果见[验收手册](docs/handbook/04-acceptance.md)。

### 最小快速开始

```bash
# 启动独立 Core（库/运行时目录自选，CLI 与桌面使用一致路径）
shiori --runtime-dir "$RUNTIME" core start --library "$LIBRARY"

# 通过 CLI 导入素材、检索并读取预览/内容
shiori --runtime-dir "$RUNTIME" import-root add "$IMPORT_ROOT"
shiori --runtime-dir "$RUNTIME" import plan --root-id "$ROOT_ID" --manifest manifest.json --json
shiori --runtime-dir "$RUNTIME" import commit --draft-id "$DRAFT_ID" --wait --json
shiori --runtime-dir "$RUNTIME" search "向上爆发" --json
shiori --runtime-dir "$RUNTIME" preview get --asset-id "$ASSET" --kind frame --json

# 启动 MCP（以素材库目录为入口，自动启动/复用 Core 并核验库身份）
SHIORI_LIBRARY_DIR="$LIBRARY" shiori-mcp

# 多库协调（两个独立 Core 注册后跨库检索/移动）
shiori --hub-dir "$HUB_DIR" hub library add --alias library-a --library "$LIB_A" --runtime-dir "$RUNTIME_A"
shiori --hub-dir "$HUB_DIR" hub search "向上爆发" --library library-a --json

# 多库工作区（0.4.0）：创建工作区并用只读 MCP 跨库检索
shiori --hub-dir "$HUB_DIR" workspace create demo --libraries library-a,library-b --default library-a
SHIORI_WORKSPACE=demo SHIORI_HUB_DIR="$HUB_DIR" shiori-mcp
```

更多命令（上传/审批/导出/时间媒体/模型/权利/访问规则/检索服务/协作合并/备份/多租户与主机接管）见下文对应章节与 `shiori --help`。

## 架构概览

```text
AI 客户端 ──MCP──> MCP 适配器 ─┐
人类 ──────UI────> Tauri UI ───┼── Core API ──> Core daemon（唯一权威）
脚本/管理员 ──CLI──────────────┘                     ├─ 权威数据库 + 内容寻址存储
                                                     └─ Workers / 派生索引
```

- **Core**：常驻权威进程，持有库目录、SQLite 目录、内容寻址 Blob、审计、任务与 outbox，并维护可重建的检索与预览派生数据；可选独立只读检索服务 `shiori-search`（归属 `crates/shiori-core`）由 Core 配置、物化派生快照并在查询时复核整合，不持有权威状态。
- **MCP 适配器**：独立进程，提供本机 stdio 与鉴权回环 HTTP 两种传输，按会话档位暴露只读、元数据写和内容写工具（当前 21 个，档位可见 13/15/21，含内容检查/试听/模型摘要与选择器 `inspect_content`、定时与模型预览 `get_previews`、时间参考 `find_similar`、权利读取 `get_rights`、搜索格式/模型过滤/facet 与 `content_locations`/时间定位提示）；可直接以素材库目录（`SHIORI_LIBRARY_DIR`/`--library`）为入口，由适配器按默认运行时（或显式提供的运行时覆盖）启动或复用独立 Core 并核验库身份；桌面端“连接 AI”向导生成的 stdio 配置在默认运行时只包含素材库目录与主体 ID（Core 使用自定义运行时则附带相同运行时覆盖），也可托管本地回环 HTTP MCP 服务并生成对应配置。
- **CLI**：面向脚本与管理员的 Core 生命周期、库管理、检索、内容（含 `content formats/inspect/units/read-unit/preview/audition`、`preview timed`、`preview model`、`media index submit`、非 PNG/时间媒体/模型文件包导入/解析与转录分析）、实时协作（`events watch`、`asset merge-metadata`、`asset merge-frame-structure`、`conflict-decisions list`）、权利与访问规则管理、交付、审批、模型分析/索引切换、多库协调（`shiori hub library/search/asset/preview/content/transfer/tenant`）与运维命令入口。
- **桌面 UI**：Tauri 2 桌面界面，围绕素材库、导入、智能体、待处理与设置五个视图支持普通用户流程，0.4.0 增加工作区/库/多 Core 控制台（Welcome 工作区入口与工作区管理、主界面工作区/活动库切换器、设置“工作区与库”、`WorkspaceManager`/`WorkspaceSearchDialog`、`core/supervisor.rs` 多 Core 监督与按活动库上下文隔离）；旧只读“多库”标签已移除，跨库搜索在工作区执行并展示来源库、重复来源与覆盖说明（库注册与工作区管理在桌面完成，跨库移动/租户仍使用 CLI）；事件流使用 `events.watch` 长轮询并按 seq 去重、在缺口或事件流代次变化时重读视图；元数据编辑器在修订冲突时提供三方合并面板（选择本地/当前/人工 JSON 值，预演后正式合并）。桌面不直接访问数据库、Blob 或派生索引，只通过 Core API 与 Hub 协调器工作。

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
  shiori-core/   Core 库、shiori-core 常驻进程与独立只读检索服务 shiori-search
  shiori-cli/    CLI 可执行文件 shiori
  shiori-hub/    多库协调器库（库注册/探测、跨库检索合并去重、跨库移动状态机）
  shiori-mcp/    MCP 适配器可执行文件 shiori-mcp
  shiori-testkit/ 仅测试用共享进程/临时目录/等待/工具探测/断言支撑（dev-dependency）
apps/desktop/    Tauri 2 + Vue 3 桌面界面与桌面壳
packaging/       Arch Linux 打包配方与发布安装说明
scripts/         版本校验、测试布局检查、发布打包与干净安装冒烟脚本
docs/            设计书、实现计划、接口契约、测试约定与验收手册
```

源码按职责分目录：`shiori-core/src/` 分为 `process/`、`storage/`、`library/`、`metadata/`、`access/`、`preview/`、`jobs/`、`collab/` 与按命令族划分的 `analysis/`、`assets/`、`import/`、`search/`、`timed/` 等目录；`shiori-hub/src/workspace.rs` 为工作区控制层与共享检索/状态 v2（被 CLI/桌面/MCP 复用）；`shiori-api/src/methods/` 与 `shiori-mcp/src/tools/` 按 API / 工具族分文件，MCP 另有 `workspace.rs`/`context.rs` 支持单库/工作区两种模式；`shiori-cli/src/cli/` 每个命令族一个模块（含 `workspace.rs`）；桌面端 `core/types/` 按 API 家族拆分，`core/workspace.ts`/`core/supervisor.rs` 与 `components/workspace/`、`components/settings/SettingsWorkspaces.vue`、`stores/workspace.ts` 支撑工作区与多 Core；测试按 suite 目录组织（`crates/shiori-cli/tests/workspace/`、`crates/shiori-mcp/tests/workspace/` 等），各目录的 `mod.rs` 说明子文件职责。


### 独立只读检索服务（可选，默认关闭）

Core 与 `shiori-search` 分进程部署；服务只读取 Core 同步的只读派生快照，权限、候选范围、版本与最终结果始终由 Core 复核。默认关闭时检索完全在 Core 内完成。通过 CLI `shiori search-service get|set|sync`（或 admin 通道 `admin.search_service.get/set/sync`）配置并同步快照后启动服务（仅字面量环回地址；端口 0 时实际地址写入私有 ready-file）；桌面“设置 → 系统与诊断”只读展示服务配置、快照有效/同步状态、文档数、代次、生成时间与 SHA-256：

```bash
# 查看状态；启用回环 endpoint 并显式同步快照（幂等键可选）
shiori --runtime-dir "$RUNTIME" search-service get --json
shiori --runtime-dir "$RUNTIME" search-service set --enabled true --endpoint 127.0.0.1:41888 --idempotency-key service-1 --json
shiori --runtime-dir "$RUNTIME" search-service sync --idempotency-key snapshot-1 --json

# 独立部署只读服务（只读 snapshot，不打开数据库/Blob；ready-file 内容为实际 IP:PORT）
# --shutdown-on-stdin-eof 提供跨平台（含 Windows）优雅关闭并清理 ready-file；Unix 也响应 SIGINT/SIGTERM
shiori-search --snapshot /data/lib/derived/search_service/snapshot.json --listen 127.0.0.1:41888 --ready-file /run/user/1000/shiori-search.ready --shutdown-on-stdin-eof

# 关闭服务（--enabled false）或不可达/超时/坏响应/截断/复核不一致时，assets.search 自动降级进程内词法检索并在 notes 记录
shiori --runtime-dir "$RUNTIME" search-service set --enabled false --json
```

非环回 endpoint 仅在 Core 进程显式设置 `SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1` 时允许，且每次查询与同步都会复核当前开关；必须置于 TLS 终止代理或 SSH 隧道等受保护传输之后。`shiori-search` 随发布归档与 Arch 包分发。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | 系统设计基准：定位、架构、数据模型、帧与序列、三档能力、MCP 接口、检索与 AI 体验 |
| [Core API 契约](docs/contracts/core-api.md) | Core 本地传输、鉴权、方法、错误码、存储/幂等语义、合成样本与预览指纹 |
| [MCP 契约](docs/contracts/mcp.md) | MCP 适配器 stdio/HTTP 行为、工具 schema、可见性、资源 URI 与错误映射 |
| [实现与交付计划](docs/IMPLEMENTATION.md) | 技术基线、交付阶段、验收条件与后续能力 |
| [安装与使用说明](packaging/release/INSTALL.md) | 发布工件校验、安装/升级/备份恢复、MCP 配置与已知限制 |
| [验收手册](docs/handbook/04-acceptance.md) | 各交付点的验收范围、结果、阶段 4.1–7 记录、阶段 7 联合验收、0.3.1 优化迭代验收、0.4.0 多库工作区与控制层验收与设计覆盖表 |
| [完整版手册](docs/handbook/03-full.md) | 阶段 4.1–7 连续选材、模型切换、权利/访问、格式、音视频、模型动画、多库、远程租户与实时协作的验收步骤，以及 0.4.0 多库工作区与控制台验收步骤 |
| [AGENTS.md](AGENTS.md) | 仓库开发约定、实现与测试命令、注释与 Git 约定 |

## 多库协调（CLI 与桌面）

协调器不替代各库，Core 仍是唯一权威。每个库用独立 `shiori-core` 启动并保持运行时目录；CLI 通过 `--hub-dir`（或 `SHIORI_HUB_DIR`）指定协调器状态目录，所有 `hub` 命令支持全局 `--json`：

```bash
# 注册两个正在运行的库（别名可重复用于检索/移动）
shiori hub library add --alias library-a --library /data/lib-a --runtime-dir /run/user/1000/shiori/a
shiori hub library add --alias library-b --library /data/lib-b --runtime-dir /run/user/1000/shiori/b
shiori hub library list
shiori hub library probe --alias library-a   # 在线/离线、库 ID、schema 与身份核对

# 跨库检索：结果带 library_alias/library_id 与 duplicate_sources，coverage 说明离线库
shiori hub search "向上爆发" --library library-a --library library-b --limit 10 --json
shiori hub search "向上爆发" --cursor "<next_cursor>" --json
shiori hub asset get --library library-a --asset-id <asset_id> --json
shiori hub preview get --library library-a --asset-id <asset_id> --kind frame --json
shiori hub preview read --library library-a --preview-id <preview_id> --output preview.png
shiori hub content read --library library-a --asset-id <asset_id> --output asset.bin
shiori hub content inspect --library library-a --asset-id <asset_id> --json

# 跨库移动：先预演，再提交；--stop-after 可模拟中断，resume 按 Core 回执恢复
shiori hub transfer plan --source library-a --target library-b --asset-id <asset_id> --json
shiori hub transfer commit --transfer-id <transfer_id> --stop-after export --json
shiori hub transfer resume --transfer-id <transfer_id> --json
shiori hub transfer resume --all --json
shiori hub transfer status --transfer-id <transfer_id> --json
shiori hub transfer list --json
```

跨库检索在合并前由各库执行权限、生命周期和过滤；内容指纹去重只比较文件引用（角色/序号/哈希/大小），协调器不读取 Blob 字节。移动按 `export → import → finalize` 顺序执行，目标库验证包与引用后才移入回收站源资产；回执与审计保留在两端 Core 与协调器状态中，备份校验/恢复保留 `transfer_receipts`。MCP 工具面保持 21 个与档位 13/15/21；单库 MCP 仍为单库绑定，多库经 0.4.0 工作区模式只读 MCP（`--workspace`，固定 13 只读工具、`search_assets.libraries` 显式多库）或协调器 CLI/桌面工作区控制台提供；当前库 schema 为 v23。桌面端“设置 → 工作区与库”使用同一 Hub 状态目录（`SHIORI_HUB_DIR` 或平台用户状态默认）注册库并管理工作区/多 Core，跨库搜索在工作区中执行；跨库移动仍使用 CLI `shiori hub transfer`。

## 多库工作区（CLI、MCP 与桌面，0.4.0）

工作区是 `shiori-hub` 中的库级控制层：只记录允许访问的已注册库集合与默认库（`WorkspaceRecord { id, name, tenant_id, libraries: [{library_alias, library_id}], default_library, created_at, updated_at }`，Hub 状态 schema v2；v1 状态/备份兼容迁移，旧版拒绝 v2）。它不是第二权威，也不是安全 ACL；每库权限、生命周期与过滤仍由各库独立 Core 执行。工作区 MCP 与桌面默认使用 Hub 默认租户 `default`，其他租户工作区用 CLI 全局 `--tenant` 管理。

```bash
# 创建工作区（ID 位置参数或 --id；--libraries 逗号/重复，--default 别名或库 ID）
shiori --hub-dir "$HUB_DIR" workspace create demo \
  --libraries library-a,library-b --default library-a --name "Demo 工作区" --json
shiori --hub-dir "$HUB_DIR" workspace list --json
shiori --hub-dir "$HUB_DIR" workspace get demo --json
shiori --hub-dir "$HUB_DIR" workspace status demo --json   # 逐库在线/身份/schema/错误，不读 admin token
shiori --hub-dir "$HUB_DIR" workspace update demo --libraries library-a,library-b --default library-b --name "Demo" --json
shiori --hub-dir "$HUB_DIR" workspace delete demo --json

# 工作区 MCP（stdio）：固定 13 个只读工具，默认库/成员选择与显式多库搜索
SHIORI_WORKSPACE=demo SHIORI_HUB_DIR="$HUB_DIR" shiori-mcp
# 工作区 MCP（回环 HTTP）：使用独立进程级 Bearer（SHIORI_MCP_HTTP_TOKEN，或自动生成仅写入 ready-file）
SHIORI_MCP_HTTP_TOKEN="<secret>" shiori-mcp http --workspace demo --hub-dir "$HUB_DIR" \
  --listen 127.0.0.1:0 --ready-file "$PRIVATE_DIR/mcp-ws-ready.json"
```

- 工作区模式固定只暴露/允许 13 个只读工具（`search_assets`、`get_assets`、`get_previews`、`read_content`、`list_facets`、`get_job`、`export_assets`、`find_similar`、`manage_candidates`、`cancel_job`、`get_capabilities`、`get_rights`、`inspect_content`）；写工具不可见并返回 `capability_required`/`workspace_read_only`。只读工具（除 `get_capabilities`）可选 `library` 选择成员库，`search_assets` 可选 `libraries` 做显式多库搜索（Hub RRF 合并、内容去重、`coverage`/`index_generations`/游标）；`list_facets`/`find_similar`/候选集/任务/导出只针对单库，导出目标不得与任一工作区库/运行时目录重叠。
- 每库使用本地 data 通道自动打开只读会话（MCP 主体/适配器环境变量；不读取 `admin.token`、不使用 `SHIORI_SESSION_TOKEN` 作为多库凭证），并校验 `library_id`/会话范围/主体与注册记录（`library_mismatch`/`library_offline`）；本地库按需启动独立 Core 且退出不停止，仅 TCP 注册/描述符库返回 `data_only_unsupported`。结果附 `library_alias`/`library_id` 归属；工作区资源 URI 为 `shiori://library/<alias>/content/...` 与 `shiori://library/<alias>/preview/...`（旧式未限定 URI 解析到默认库），`_meta.shiori` 附库归属，`resources/list` 仍为静态空列表；`get_capabilities` 空输入返回工作区元信息、逐库 `alias/library_id/name?/default/online/effective_tier/error?` 与 13 个 `visible_tools`。
- 启动参数互斥：`--workspace`/`SHIORI_WORKSPACE` 与 `--library`/`SHIORI_LIBRARY_DIR`/`--runtime-dir`/`SHIORI_RUNTIME_DIR`/`SHIORI_SESSION_TOKEN` 不得同时设置（单库模式提供 `--hub-dir` 也为配置错误，`SHIORI_HUB_DIR` 单库忽略），冲突/未知工作区/无效 Hub 状态退出码 `2`；单库模式的行为、输出、ready-file 与令牌语义保持不变。
- 桌面端：Welcome 工作区入口与工作区管理（`WorkspaceManager`/`WorkspaceSearchDialog`）、主界面工作区/活动库切换器、设置“工作区与库”注册 Hub 库/管理工作区/查看多 Core；`core/supervisor.rs` 为每库独立锁与生命周期，切换活动库不停止其他 Core、启停不全局停止 MCP；`core_request`/`core_events`/上传按 `library_id` 路由；MCP HTTP 按 `(workspace_id, principal_id)` 键管理并启动 `shiori-mcp http --workspace ... --hub-dir ...`；偏好 v2 兼容 v1（`AgentProfile.workspace_id`、`last_workspace`、`active_library_by_workspace`，不保存令牌）；前端按活动库隔离缓存/事件/KeepAlive/导航/导入/集合/facets/预览与待办审批（审批按活动库路由，不跨库汇总）；“连接 AI”向导支持工作区只读 stdio/HTTP 与唯一 server key（缺省 `shiori`，冲突不落盘），单库配置保留高级兼容。多库同时使用需各库独立运行时目录；无跨库待办汇总与 Vue 组件挂载/E2E 测试。

### 多租户、远程 TCP 与主机接管

租户归属保存于各库设置（`admin.tenant.get/set/stats`）；Hub 默认租户为 `default`，CLI 以全局 `--tenant ID` 指定当前租户，所有库/检索/路由/转移操作按租户隔离。Core 保留本地 socket/pipe，同时可用 `--data-listen 127.0.0.1:0 --admin-listen 127.0.0.1:0` 启用环回 TCP，实际地址写入运行时目录 `data.tcp`/`admin.tcp`。非环回绑定需显式设置 `SHIORI_ALLOW_REMOTE_BIND=1`，且必须置于 TLS 终止代理或 SSH/受保护隧道之后；Core 不内置 TLS，不提供未认证远程入口。Hub 直连同样默认仅环回，非环回需 `SHIORI_ALLOW_REMOTE_HUB_CONNECT=1`。

```bash
# 用环回 TCP 启动 Core（运行时写入 data.tcp / admin.tcp）
shiori --runtime-dir /run/user/1000/shiori/a core start   --library /data/lib-a --data-listen 127.0.0.1:0 --admin-listen 127.0.0.1:0 --json

# 租户注册与配额；令牌来源可用 env 或文件，默认读取运行时 admin.token，令牌值不入状态/日志/输出
SHIORI_A_ADMIN_TOKEN=$(cat /run/user/1000/shiori/a/admin.token) shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub library add --alias library-a   --library /data/lib-a --runtime-dir /run/user/1000/shiori/a   --data-address 127.0.0.1:41001 --admin-address 127.0.0.1:41002   --admin-token-env SHIORI_A_ADMIN_TOKEN
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub tenant get --json
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub tenant set-quota   --max-libraries 4 --max-transfer-bytes 536870912
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub search "query" --json

# 备份恢复到新路径并启动新 Core 后接管（旧 Core 需释放写权；失败不改注册）
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub library failover --alias library-a   --library /data/lib-a-restored --runtime-dir /run/user/1000/shiori/a-restored --json

# core restart/upgrade 保留原 TCP 监听地址，并在原监听非环回时向后继 Core 传递 SHIORI_ALLOW_REMOTE_BIND=1
shiori --runtime-dir /run/user/1000/shiori/a core restart --json
```

隔离边界：目录、内容、索引、任务、输出、配额、事件、审计与备份按租户专属库/Core/运行时/备份隔离，禁止跨租户共享库目录、Blob 或 Core；模型提供方与出域策略按库（即按租户）独立配置。远程 UI/MCP 经本地运行时、受保护隧道或反向代理访问 Core，仍由 Core 校验会话、三档能力、ACL、字段策略与生命周期。

### 实时协作与冲突合并（CLI 与桌面）

协作事件通过 `events.watch` 长轮询获取：有可见事件立即返回，否则在单请求内等待直到出现事件/超时/会话撤销/访问代次变化，结果包含 `events`/`next_seq`/`latest_seq`/`oldest_available_seq`/`has_more`/`gap`/`stream_epoch`/`timed_out`；`data.actor` 含 `principal_kind`/`principal_id`/`session_id`/`adapter`（不含令牌），元数据事件带 `changed_fields`/`metadata_revision`/`previous_revision`。CLI 与桌面可按游标重连并按 `seq` 去重；`gap` 或 `stream_epoch` 变化（库恢复递增）时重读视图。

```bash
# 立即读取或等待新事件（--follow 持续轮询；文本输出稳定键值，--json 输出完整结果）
shiori --runtime-dir "$RUNTIME" events watch --after-seq 0 --timeout-ms 0 --json
shiori --runtime-dir "$RUNTIME" events watch --after-seq "$SEQ" --timeout-ms 5000 --follow

# 元数据三方合并：先用无 choices 预演得到冲突；needs_resolution 退出码为 0，脚本检查 status/conflicts
shiori --runtime-dir "$RUNTIME" asset merge-metadata \
  --asset-id "$ASSET" --base-revision 1 --expected-revision 2 \
  --patch '{"title":"我的标题"}' --json
shiori --runtime-dir "$RUNTIME" asset merge-metadata \
  --asset-id "$ASSET" --base-revision 1 --expected-revision 2 \
  --patch '{"title":"我的标题"}' \
  --choices '[{"field":"title","decision":"manual","value":"合并后的标题"}]' \
  --dry-run --json
shiori --runtime-dir "$RUNTIME" asset merge-metadata \
  --asset-id "$ASSET" --base-revision 1 --expected-revision 2 \
  --patch '{"title":"我的标题"}' \
  --choices choices.json --idempotency-key merge-1 --json

# 播放语义合并：基于历史版本基线、以当前版本为前置；stale_version 非零退出
shiori --runtime-dir "$RUNTIME" asset merge-frame-structure \
  --asset-id "$ASSET" --base-version-id "$V1" --expected-version-id "$V2" \
  --frame-structure frame_structure.json --choices choices.json --dry-run --json

# 查看已记录的决定（仅 admin 通道；按时间倒序、decision_id 游标分页）
shiori --runtime-dir "$RUNTIME" conflict-decisions list --asset-id "$ASSET" --kind metadata --limit 50 --json
```

`needs_resolution` 表示仍有未解决冲突且未写入权威、幂等记录、审计、事件或决定记录；`dry_run` 不写入任何状态；实际合并写入 `conflict_decisions` 并发出 `asset.metadata_merged`/`asset.frame_structure_merged` 事件。桌面元数据编辑器在 `stale_revision` 时提供三方合并面板；帧结构合并当前由 CLI/API 提供（桌面无帧结构编辑入口）。MCP 工具面保持 21 个与档位 13/15/21（AI 继续使用 `update_metadata`/`set_frame_structure` 并接收 `stale_revision`/`stale_version`，合并入口面向人类 CLI/UI）。

## 限制与未验证项

- **未验证平台/部署**：Windows 原生构建与运行、Arch 实机 makepkg/pacman 安装、GitHub Actions 实跑、真实跨主机远程部署与 TLS 终止代理、真实外部模型供应商质量/延迟/计费、真实专用 3D/Spine/Live2D 游戏引擎运行时加载导出包，以及发布版桌面二进制与原生 GUI 手工点击走查均未验证；完整版与 0.4.0 release profile 工件尚未重建（本次仅 Tauri debug `--no-bundle` 构建）。本地 Linux 自动测试通过不代表未执行平台的结果。
- **模型与渲染边界**：内置模型渲染器是确定性的静态/拼图预览，不模拟完整 3D/Spine IK/约束/网格变形或 Live2D moc3 姿态；独立二进制模型包（`spine_skel`/`moc3`/`fbx`/`blend`）仅做识别与头部报告；模型视觉向量/跨模态重排未单独实现。
- **桌面与工作区范围**：保持五视图并新增工作区/库/多 Core 控制台（Welcome 入口与管理、切换器、设置“工作区与库”）；事件流为 `events.watch` 长轮询、元数据冲突提供合并面板；帧结构合并、租户管理与权限/访问规则仍通过 CLI/API；工作区 MCP 默认租户 `default`、仅本地 data 端点（远程 TCP 返回 `data_only_unsupported` 且不自动启动）；桌面多库需各库独立 runtime、无跨库待办汇总；未执行真实原生 GUI 手工走查，无 Vue 组件挂载/E2E 测试。
- **协作与安全边界**：Core 不内置 TLS，非环回监听/检索服务/直连需显式环境开关并置于受保护传输之后；访问规则提供资源/字段/集合读取隔离，系统不承担数字版权管理（DRM）或自动合规裁决。

## 开发

需要 Rust、Node.js、pnpm，以及 Tauri 的平台构建依赖（Windows 使用 WebView2；Debian/Ubuntu 的依赖与 CI 一致）：

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev patchelf

pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
pnpm --dir apps/desktop tauri build --debug --no-bundle
```

完整的构建、测试、发布打包与仓库约定见 [AGENTS.md](AGENTS.md)；安装、升级、备份恢复与 MCP 配置见 [packaging/release/INSTALL.md](packaging/release/INSTALL.md)。
