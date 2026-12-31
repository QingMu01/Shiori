# Core API 契约

| 项目 | 内容 |
|---|---|
| 版本 | v0.54 |
| 日期 | 2026-12-31 |
| 状态 | 接口真源（阶段 0.1–1.2、1.3a–1.3d、阶段 2、阶段 3.1、阶段 3.2 交付与运维、阶段 3.3 单机发布、阶段 4.1 连续选材、阶段 4.2 模型切换/索引代次、阶段 4.3 权利事实/独立读取访问控制、阶段 5.1 格式适配、阶段 5.2A 时间媒体与采样交付、阶段 5.2B 时间媒体检索/字幕/转写/试听、阶段 5.3 模型与骨骼动画、阶段 6.1 多库协调/跨库移动及阶段 6.2A 远程 TCP 传输/多租户归属与主机接管 Core/API 与协调器、CLI 及阶段 6.2B 独立只读检索服务 Core/API 与 `shiori-search` 及阶段 6.3 实时协作与冲突处理 Core/API（`events.watch`、`assets.merge_metadata`、`assets.merge_frame_structure`、`admin.conflict_decisions.list`、schema v23）及阶段 7 历史库升级/联合验收文档签收均已完成；2026-12-26 的 0.3.1 优化迭代补充预览缩略图 `max_size`、`frame_selector = representative`、`category` 过滤与显式 facet、集合结果 `name`、内联预览返回/省略计数与中文停用词分隔，并优化 worker 对账/快照读取但不改变库 schema；库 schema 当前 v23（v22→v23 迁移，阶段 7 与 0.3.1 未改变 schema）；MCP 工具面保持 21/13/15/21（阶段 6.3/7 与 0.3.1 不新增 MCP 工具）；桌面端同步管理通道白名单/薄包装（未新增协作或跨库移动 UI）；完整版本地开发与自动验收已完成，Windows 原生/Arch 实机/CI 实跑/真实外部模型/发布版桌面工件仍未验证；2026-12-30 的应用版本 0.4.0 多库工作区与控制层已实现并完成本地自动验收，仅位于本地控制层 `shiori-hub`、CLI、MCP 工作区模式与桌面控制台；Core API 方法、通道、DTO 与库 schema v23 均不变，MCP 工具面保持 21/13/15/21（工作区模式由适配器固定只读 13 工具）；2026-12-31 本地导入增强：静态图扩展至 JPEG/PSD、新增 `.tpsheet` 图集与 PMX 包识别、放宽单文件 512 MiB/会话 256 文件/包 256 文件限制、桌面端支持非 PNG 扫描与模型/图集自动打包及任意条目移除，库 schema v23 与 MCP 工具面不变 |
| 协议版本 | `1` |
| 设计依据 | [设计书 v0.43](../DESIGN.md) · [实现与交付计划 v0.41](../IMPLEMENTATION.md) |
| 对应类型 | `crates/shiori-api` |

本文定义 Core daemon 的本地传输、通道鉴权、方法、错误、存储语义、合成样本和预览/指纹规则。接口字段、错误码和信封以本文为准；实现、测试与 `crates/shiori-api` 的 DTO 必须与本文同步。设计行为以设计书为准，交付范围以实现计划为准。

## 1. 规范与版本兼容

- **协议版本**：所有信封带 `protocol_version: "1"`。服务端收到其他值时返回 `invalid_request`，`details.reason = "unsupported_protocol_version"`，并附 `supported_protocol_versions: ["1"]`。客户端不得重试，需升级后重连。
- **API 版本**：`server.info` 返回 `api_version: "1"`；同一协议版本内只做向后兼容的字段扩展。客户端必须忽略响应中未知字段；服务端拒绝请求中未知字段（`invalid_request`，`details.reason = "unknown_field"`，`details.field` 指出字段）。
- **枚举扩展与未知值**：同一 API 版本内允许向响应中的字符串枚举追加新值（例如 `HitReasonKind`、`RetrievalMode`、`TaskKind` 已新增的检索理由与 `query_embedding`）。客户端反向解码时必须把无法识别的值映射为安全的 `unknown` 哨兵而不是解码失败或协议错误；适配器/CLI 文本输出使用 snake_case 稳定名称（如 `text_vector`、`query_embedding`），未知值输出 `unknown`。已知值名称与既有 JSON 示例保持不变。请求中的枚举字段仍只接受当前契约列出的值（未知 `task_kind`/能力项等返回 `invalid_request`，`details.reason = "invalid_value"`）。
- **库 schema 版本**：`server.info` 返回 `library_schema_version`（当前契约定为 `23`，当前实现为 `23`；阶段 6.3 实现自 v22 单次迁移至 v23，阶段 6.2B 保持 v22 无迁移，阶段 6.1 实现自 v21 单次迁移至 v22，阶段 5.3 实现自 v20 单次迁移至 v21，阶段 5.2B 实现自 v19 单次迁移至 v20，阶段 5.2A 实现自 v18 单次迁移至 v19，阶段 5.1 实现自 v17 单次迁移至 v18，阶段 4.3 至 v17，阶段 4.2 至 v16，阶段 4.1 至 v15，阶段 3.2 至 v14，阶段 3.1 及以前的实现为 v13）。Core 启动时在取得库排他锁后自动执行向前迁移；若检测到旧 schema 需要迁移，先备份权威 `catalog.db` 与 `library.json` 到 `<library>/backups/migration-v{from}-to-v{to}-{timestamp}/`（备份成功并落盘后才应用迁移，备份失败拒绝启动且不修改原库；新库或已是最新版本不创建迁移备份）。全部待执行迁移与 `schema_migrations` 版本记录在同一 SQLite 事务中提交：任一步失败整体回滚，原数据库与 `library.json` 保持迁移前状态，已创建的备份保留；迁移过程中进程崩溃/断电时，已提交事务保留、未提交事务回滚，下次启动按 `schema_migrations` 当前版本继续（未提交则重新生成备份并重试，已提交则补齐 `library.json`）。遇到高于支持的库 schema 时 Core 明确拒绝启动并退出（退出码 `4`），不迁移也不写入。MVP 不提供管理员迁移方法。schema v19 为时间媒体与采样交付一次迁移：将 `asset_classes` 中 `timed_media` 行的 `support_status` 更新为 `supported` 并更新说明（表结构沿用 v18，不重建 `assets`）；新增 `timed_tracks`（`version_id` 外键级联、`track_id`、`stream_index`、`kind` 取 `video`/`audio`/`subtitle`/`data`、`codec`、`codec_tag`、非零有理时间基 `time_base_num`/`time_base_den`、`start_pts`、可选 `duration_pts`/`duration_ms`、可选帧率 `frame_rate_num`/`frame_rate_den`、宽高、可选 SAR `sar_num`/`sar_den`、`rotation`、显示宽高 `display_width`/`display_height`、`language`、`metadata_json`、`created_at`，主键 `(version_id, track_id)`、唯一 `(version_id, stream_index)` 与索引 `(version_id, kind, stream_index)`）、`media_frames`（版本/轨道外键级联、`frame_key`、`decode_index`、`source_pts_ticks`、可选 `duration_ticks`、`keyframe`、`sample_roles_json`、帧几何/SAR/旋转、可选 `pixel_sha256`/`png_cache_key`、`created_at`，主键 `(version_id, track_id, frame_key)`、唯一 `(version_id, track_id, decode_index)` 与索引 `(version_id, track_id, source_pts_ticks)`）与 `media_checkpoints`（`checkpoint_key` 主键、`version_id` 外键、可选轨道/时间范围/阶段、`status` 取 `partial`/`done`/`failed`、`cursor_json`、可选 `output_digest`、`updated_at`，供阶段 5.2B 分段任务复用）；`content_units` 增加可空 `track_id`/`start_ms`/`end_ms` 列与索引 `(version_id, track_id, start_ms, end_ms)`。旧资产、版本、元数据与既有派生数据保留；新表初始为空。`timed_tracks`/`media_frames`/`media_checkpoints` 属于可重建派生数据，备份校验覆盖新表新列，恢复清空后按权威视频 Blob 懒重建。schema v20 为时间媒体检索、字幕、转写与试听一次迁移：重建 `analysis_policies`、`analysis_units`、`analysis_results` 与 `analysis_index_heads`，将 `task_kind` CHECK 扩展为包含 `transcription`（保留既有行、索引与默认策略，并向 `analysis_policies` 补入默认禁用的 manual `transcription` 策略）；`analysis_vectors` 保持 `text_embedding`/`visual_embedding` 两值不变；新增派生表 `media_index_state`（`version_id` 主键外键级联、`asset_id`、`source_digest`、`status` 取 `pending`/`partial`/`done`/`failed`、`statistics_json`、`warnings_json`、`tools_json`、可选 `job_id`、`updated_at`，及 `(asset_id, version_id)` 索引）并标记搜索文档重建。备份 v20 校验新表/列与 transcription 策略行，恢复清空派生表（含 `media_index_state` 与检查点）后由后台补齐媒体索引任务或按权威 Blob 懒重建；迁移前备份、单事务回滚与高于支持 schema 退出码 4 语义不变。schema v21 为模型与骨骼动画一次迁移：仅将 `asset_classes` 中 `model` 行的 `support_status` 更新为 `supported` 并更新说明（不新增表或列，复用 `content_profiles`/`content_units`/`derived_outputs` 与预览缓存）；旧资产、版本、元数据、内容派生与预览缓存行保留。备份校验 v21 额外要求存在 `asset_classes.model` 且 `support_status = 'supported'`（v20 备份在恢复迁移后校验），恢复清空内容派生与预览输出后按权威模型文件包懒重建。阶段 6.2A 不修改库 schema（保持 v22，无迁移；租户归属使用既有 `settings` 表的 `tenant_id` 键）。schema v22 为多库协调与跨库移动一次迁移：新增 `transfer_receipts` 权威/审计回执表（`transfer_id`、`direction` 取 `export`/`import`、`peer_library_id`、`asset_id`、可选 `source_version_id`、可选 `metadata_revision`（≥1）、可选 `package_digest`、`state` 取 `exported`/`imported`/`finalized`、`detail_json` 默认 `{}`、`created_at`/`updated_at`，主键 `(transfer_id, direction)`，索引 `(asset_id, direction)`）；不修改既有表与行。备份校验 v22 额外要求 `transfer_receipts` 全部列存在且每行方向/状态配对（export 为 exported/finalized、import 为 imported）、摘要为 64 位小写十六进制、详情为 JSON 对象、标识非空；恢复保留回执不受派生清理影响。schema v23 为实时协作与冲突处理一次迁移：新增 `conflict_decisions` 表（`decision_id` 主键、`asset_id`、`kind` 取 `metadata`/`frame_structure`、`base_ref`、`expected_ref`、可选 `result_ref`、`choices_json` 默认 `[]`、`actor_json` 默认 `{}`、`created_at`、`detail_json` 默认 `{}`，索引 `(asset_id, kind, created_at, decision_id)` 与 `(created_at, decision_id)`）并在 `settings` 写入 `event_stream_epoch`（默认 `0`）；既有表与行保持不变（`conflict_decisions` 初始为空）。备份校验 v23 额外要求表/列存在并校验行必填字段、`kind` 枚举、RFC3339 `created_at`、`choices_json`（对象数组或含对象数组 `choices` 的对象）、`actor_json`/`detail_json` 为 JSON 对象；恢复保留决定记录、事件与审计，并把 `event_stream_epoch` 从快照值递增，写入 `library.restored` 事件。schema v18 为格式适配一次迁移：新增 `asset_classes` 注册表（`class_id` PK、label、`support_status` 取 `supported`/`reserved`、`frame_based`、`description`、`introduced_schema`，并写入 `static_image`/`frame_sequence`/`document`/`timed_media`/`model`/`bundle`/`opaque` 行）；重建 `assets` 使 `asset_class` 以外键引用 `asset_classes(class_id)`（保留全部既有列与数据，迁移事务外临时 `PRAGMA foreign_keys = OFF`、事务内执行 `foreign_key_check` 与 `integrity_check` 后恢复）；`version_file_refs` 增加可空 `relative_path`；新增 `content_profiles`（每版本一行：format/version/subtype、parser id/version、parse_state、preview_state、statistics/warnings/dependencies/tools/limitations JSON 与时间戳）与 `content_units`（确定性 `unit_id` PK、版本/资产、文件角色与 ordinal/relative_path、unit_kind、locator_json、text/text_sha256、order_index、metadata_json、created_at 及版本/资产/种类/顺序索引）；`search_documents` 增加 `content_json` 并标记重建。旧资产、版本、元数据、集合、关系、审批、权利与规则行保留；备份/恢复校验覆盖新表/新列/外键与类别行。schema v17 新增 `asset_rights`（每资产一行，7 个权利字段各保存 `known` 标志与值，`valid_from`/`valid_until` 并存规范化 UTC RFC3339 与 epoch；`review_status` 默认 `unknown`；含 `revision`/`updated_at`/`updated_by_json`）、`asset_rights_history`（主键 `(asset_id, revision)`，记录 `source_json`、逐字段前后变化 `changes_json` 与可选 `batch_id`）、`access_rules`（按主体绑定的 allow/deny 读取规则，含资源、字段与集合范围）及 `settings.access_generation`（初始 `0`）；既有资产在迁移中种入 revision 1 全部未知权利与 `source.kind = system / policy = schema_v17_seed` 历史，新资产创建路径写入同形种子。schema v7 迁移重建 `version_file_refs`，主键改为 `(version_id, role, ordinal)` 并保留请求顺序列；既有行按原顺序保留、`ordinal` 复制为 0；迁移前后的备份与单事务语义不变。schema v8 清理既有重复的活跃分析单元（`queued`/`running` 按规范化目标与 queued 作用域合并到最小 `unit_id`，关联 `job_items.unit_id` 一并重定向）并建立唯一索引 `idx_analysis_units_active_target`（规范化目标，活跃状态）与 `idx_analysis_units_queued_scope`（queued 单元作用域），防止同一输入身份被重复派发。schema v9 为 `search_documents` 增加 `semantic_json`（存储当前有效语义建议的身份与文本，供词法索引重建核对），并扩展 `controlled_terms` 的中英文同义别名（含向上/向下/特效/受击/循环/透明/起始/峰值/消散/角色脚下等）；旧文档的 `semantic_json` 默认为 `{}`，重建时由 Core 从权威字段与当前有效派生建议重新生成。schema v9 迁移同时将 `search_documents_reconcile` 标记为 `true`，后台协调器据此重建搜索文档；协调器还比对当前别名、语义建议与文档字段内容，检测到漂移后重建。旧库中 `processor_version` 为 `1` 或缺少 `manifest_json` 的 `version_stats` 派生输出由后台协调逻辑按当前处理器版本重新入队重建，不修改权威元数据。schema v10 为画面文字 OCR 任务扩展分析实体：重建 `analysis_policies`（`task_kind` CHECK 增加 `ocr`，保留既有策略行并补入默认禁用的 `ocr` 策略）、`analysis_units`（`task_kind` CHECK 增加 `ocr`，保留既有单元并重建既有索引）与 `analysis_results`（`task_kind` CHECK 增加 `ocr`，保留既有语义结果）；为 `search_documents` 增加 `ocr_json`（存储当前有效可定位 OCR 区域文本，供词法索引重建核对，默认 `[]`）；同时将 `search_documents_reconcile` 标记为 `true`，由后台协调器重建搜索文档。v0.15 的语义长序列分段复用既有 `analysis_units`、`analysis_results` 与 `frame_key` 列，不新增迁移，库 schema 仍为 `10`。schema v12 增加受控上传会话（`upload_sessions`、`upload_files`）、为 `assets` 增加 `trashed_at_epoch` 以按调整后的保留期限重算 `purge_after`，并让 `import_drafts` 记录来源类型（`root` 或 `upload`）与上传会话引用；回收站保留秒数保存在 `settings` 键 `trash_retention_seconds`（缺省 604800），无需额外表。既有行保持，导入已提交/草稿行为不变。schema v11 增加集合与成员（`collections`、`collection_members`，成员变化推进资产元数据修订）、字段策略（`field_policies`，为 10 个描述性字段写入默认 `open` 行）、资产关系（`asset_relations`）与标签晋升记录（`tag_promotions`），并以 `settings` 键 `tag_promotion_policy` 保存库级晋升策略（默认 `{"enabled":false,"min_confidence":0.8}`，无需专用表）；既有元数据行不变，字段来源 JSON 新增的复核状态、策略与晋升批次按缺省值补齐（导入、人工与管理员写入视为已复核，AI 写入视为未复核）。schema v13 为标签晋升增加逐标签归属表 `tag_promotion_tags`（`promotion_id`、`asset_id`、`tag`、`batch_key`、`version_id`、`added_at`、`taken_over_at`、`reverted_at`，主键 `(promotion_id, tag)`），用于同一版本多批晋升的独立回滚、换版全部失效与显式重写保护；迁移时从既有 `tag_promotions.tags_json` 回填所有权行，若 tags 字段来源缺失或已不是 `tag_promotion` 则将未回滚行标记为已被显式接管。schema v14 为交付与运维一次迁移新增：`output_roots`（根输出目录）、`session_output_roots`（会话输出根授权）、`export_deliveries` 与 `export_delivery_items`（受控导出交付与逐项记录）、`asset_derivations`（另存为新资产的来源与处理规格）与 `approvals`（人工审批）表及对应索引，并在 `settings` 键 `approval_policy` 写入默认策略 `{"bulk_delete_threshold":10,"approval_ttl_seconds":3600,"restricted_field_approval":true,"max_pending_per_session":20}`；不修改 `sessions`、`asset_versions` 等既有主表结构，会话输出范围通过 `session_output_roots` 关联，另存来源由 `asset_derivations`、`derived_from` 关系与审计记录，资产与版本主表不新增列。既有行保持不变，迁移前备份与单事务语义不变。schema v15 为连续选材与任务控制一次迁移新增：`candidate_sets`（`candidate_set_id`、`owner_kind` 取 `session`/`admin`、`owner_session_id`、`owner_principal_kind`/`owner_principal_id`、`name`、`revision`、`capacity`、`created_at`/`updated_at`/`expires_at`/`expires_epoch`）、`candidate_items`（`candidate_set_id` 外键级联删除、`item_index`、全局唯一 `item_id`、`asset_id`、捕获的 `version_id`、可选 `sequence_name`/`frame_key`、捕获的 `metadata_revision`、`added_at`，主键 `(candidate_set_id, item_index)`）与 `job_history`（`seq` 自增、`job_id`、`at`、`kind`、`detail_json`，索引 `(job_id, seq)`）表及索引，并为 `jobs` 增加 `cancel_requested_at`、`cancel_reason` 列（既有任务行默认为 NULL）；不修改既有表结构或行数据，迁移前备份与单事务语义不变。
schema v16 为模型切换与索引代次一次迁移：为 `analysis_providers` 增加 `deployment`（`external`/`local`/`hybrid`，默认 `external`）、`local_capabilities_json`（默认 `[]`）与 `shared_image_text_space`（默认 `0`）；为 `analysis_units` 增加 `provider_pinned`（默认 `0`）；为 `analysis_usage` 与 `analysis_outbound_log` 增加 `external`（默认 `1`）；重建唯一索引 `idx_analysis_units_active_target` 与 `idx_analysis_units_queued_scope`，纳入 `COALESCE(provider_id,'')`、`COALESCE(model,'')`、`COALESCE(model_version,'')` 与 `provider_pinned`，使同一输入可在不同模型空间和固定/普通批次并存；新增 `analysis_index_heads`（`task_kind` 主键（四类任务）、`provider_id`、`model`、`model_version`、`generation > 0`、`space_id`、可选 `switch_job_id`、`activated_at`，以及可选的上一代 `prev_provider_id`/`prev_model`/`prev_model_version`/`prev_generation`/`prev_space_id`/`prev_activated_at`）。既有行使用默认值保持行为，迁移前备份与单事务语义不变。
- **公共格式**：
  - ID 为小写 UUID 字符串（`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`）；`session_id` 用作 token 的一段。
  - 时间为 UTC RFC 3339 字符串，例如 `2026-12-17T10:00:00Z`。
  - SHA-256 为 64 位小写十六进制字符串。
  - 字节数为无符号整数；字符串长度按 Unicode 标量计。
  - 路径：库内路径相对库根保存；导入 manifest 的 `source` 使用 `/` 分隔的相对路径，禁止绝对路径、`..`、盘符和 NUL，且规范化后必须位于授权根内（含符号链接解析后）。
- **字段可选出没**：标为可选的字段在值不存在时从 JSON 对象中省略；`Vec` 型结果字段在空时输出 `[]`（`MetadataFields` 的空列表可省略，语义等同缺失）。错误信封的 `details` 始终是对象，无附加信息时为 `{}`。

## 2. 传输与运行时目录

### 2.1 帧协议

- 本地连接采用 **NDJSON**：每条消息是一个 UTF-8 编码的 JSON 对象，以 `\n` 结束；对象内不得包含未转义换行。
- 一条连接上客户端每次发送一个请求并等待对应响应（不交错请求）；服务端可按连接顺序处理，但不同连接之间并发处理。请求的 `id` 在连接内唯一，响应必须回显同 `id`；无法解析信封时响应 `id` 为 `null`，服务端可随后关闭该连接。
- 上限：
  - 请求帧（含 `\n`）≤ `4,194,304` 字节（4 MiB）。超限返回 `invalid_request`（`details.reason = "frame_too_large"`，附 `max_bytes`），随后关闭连接。
  - 响应帧（含 `\n`）≤ `67,108,864` 字节（64 MiB）。
  - 静态图源文件（PNG/JPEG/PSD）上限 64 MiB、单边分辨率上限 8192 像素、总像素上限 67,108,864（8192×8192）；非静态图导入/包源文件的流式读取上限为 512 MiB（对应单文件上传上限，见 §8.36）；预览输出受尺寸/像素预算约束（单帧预览布局允许源边/像素上限加固定边距与标签区开销：最大边 8,256、总像素 67,633,152；多帧使用受控多帧上限，见 §8.16）。源图超限错误 details 附 `source_width`/`source_height`；超限是逐项/请求级 `invalid_request`（`details.reason` 指明具体限制）。
- 连接断开不影响已提交的权威状态；写命令重试依赖幂等键（见第 6 节）。
- **可选 TCP 传输**：Core 可通过 `--data-listen IP:PORT` / `--admin-listen IP:PORT` 在同一运行时目录下额外启用数据/管理通道的 TCP 监听；TCP 连接与本地 Unix socket/named pipe 使用完全相同的 NDJSON 帧、大小上限、逐连接并发、通道鉴权、会话范围、幂等与关闭语义。连接建立使用短超时（客户端 `shiori-api` 默认 3 秒）；写响应默认 15 秒超时；每个连接的空闲/首帧组装默认 60 秒超时（已建立连接在每次收到完整帧后重置），超时即关闭并释放连接名额。全进程活动连接数默认上限 128，超限时停止接受并直接关闭新连接、释放计数（不计入 in-flight 请求）；可用 `SHIORI_MAX_CONNECTIONS`、`SHIORI_CONNECTION_IDLE_TIMEOUT_MS`、`SHIORI_CONNECTION_WRITE_TIMEOUT_MS` 显式覆盖用于受限运维与测试。收到 `admin.shutdown` 或进程信号后停止接受新连接、等待在途请求（最多 5 秒）并通知活动连接在约 2 秒内退出，随后清理端点并退出；已读取到但尚未分派的请求不会在关闭后启动。令牌（会话 token 与 `admin.token`）仍强制在信封内容校验，日志、错误与描述符均不包含令牌。Core 本身不内置 TLS；跨主机必须经 TLS 终止代理、SSH 端口转发或等效受保护隧道访问，不得直接暴露未认证的远程入口。

### 2.2 运行时目录与库目录

运行时目录位于库目录之外，由 Core 启动参数/环境指定。Core 负责创建并限制访问权限。

```text
<runtime>/                  # 库外；仅 Core 与本地人类 CLI/UI 可访问
  admin.token               # 单行管理员令牌；Unix 权限 0600，Windows 仅当前用户 ACL
  admin.sock  | admin.pipe  # 管理通道端点
  data.sock   | data.pipe   # 数据通道端点
  admin.tcp                 # 可选：管理 TCP 监听实际 host:port（单行，0600）
  data.tcp                  # 可选：数据 TCP 监听实际 host:port（单行，0600）
<library>/
  library.json              # 库标识、schema 版本、创建信息
  catalog.db                # SQLite(WAL)：权威目录、元数据、版本、权限、审计、任务、幂等结果
  blobs/ab/cd/<sha256>      # 不可变内容，按 SHA-256 前缀分层
  derived/                  # 可重建的预览、缓存和索引
  tmp/                      # 导入/写入暂存区
  backups/                  # 迁移前备份（仅在旧 schema 升级时创建）
  core.lock                 # 单实例排他锁
```

- **隔离**：运行时目录必须位于库目录之外，二者不得相同或互相包含（双向检查）。违反时 Core 在创建目录、迁移或写入前明确启动失败。
- **可选 TCP 参数与描述符**：`--data-listen IP:PORT` / `--admin-listen IP:PORT` 可单独启用对应通道（地址为字面量 IP:PORT；端口 `0` 由系统分配实际端口）。绑定成功后 Core 将实际地址以单行 `host:port` 原子写入运行时的 `data.tcp`/`admin.tcp`（Unix 0600、仅当前用户可读）；未启用时文件不存在，启动清理旧描述符，关闭时删除。`admin.server.info` 的 `data_listen?`/`admin_listen?` 返回实际地址（仅管理员、不含令牌）。默认仅允许字面量环回 IP（`127.0.0.0/8`、`::1`）；非环回地址必须显式设置 `SHIORI_ALLOW_REMOTE_BIND=1`，否则 Core 启动失败并以稳定错误退出（权限类退出码 `5`，消息包含该环境变量与 TLS/隧道提示）。
- **Linux**：`admin.sock`、`data.sock` 为 Unix domain socket；文件系统权限仅允许受保护账户访问。
- **Windows**：`admin.pipe`、`data.pipe` 各是一个单行文本文件，内容为命名管道全路径（Core 写成 `\\.\pipe\shiori-<library_id>-admin-<instance>` 与 `\\.\pipe\shiori-<library_id>-data-<instance>`，其中 `<instance>` 为每次端点绑定生成的唯一标识；同一库 ID 的多个 Core 实例——例如备份恢复出的新库与原库并行运行——即使使用相同 `library_id`，只要运行时目录不同也不会共用管道）；客户端读取描述文件后连接。运行时目录、库目录和 `admin.token` 的 ACL 收紧为仅当前用户可访问。
- **单实例**：Core 在打开库或执行迁移前必须先取得 `<library>/core.lock` 排他锁；已有实例时第二个 Core 启动失败并报告已有实例，不能执行迁移或写入。
- MCP 适配器只能访问数据通道端点和会话凭证（环境变量或用户私有状态目录中的自助会话缓存），不得读取 `admin.token`、`admin.sock`/`admin.pipe` 或库目录内容。自助会话缓存目录仅当前用户可访问（Unix 0700/0600）。`admin.token` 是 32 字节随机值的十六进制单行表示，Core 在启动时若不存在则创建；权限不符时拒绝服务。

## 3. 通道、鉴权与主体

通道由连接端点决定，信封不能自行声明通道。

| 通道 | 允许的 `token` | 主体 | 用途 |
|---|---|---|---|
| data | 会话 token | 该会话绑定的 AI 或人类主体 | CLI/UI/MCP 的普通方法 |
| admin | `admin.token` 明文 | 本地人类管理员 | 全部管理方法与普通方法 |

- **会话 token**：格式 `shiori_<session_id>_<secret>`，其中 `session_id` 为小写 UUID，`secret` 为 32 字节随机值的 64 位小写十六进制。Core 仅保存完整 token 的 SHA-256，不在日志、审计或错误中记录明文。明文只在 `session.open` 或 `admin.session.issue` 响应中返回一次；Core 无法再次取回。
- **自助会话**：仅本地 data 通道（Unix socket/named pipe，文件权限 0600）的 `session.open` 无需 token，任意主体（`ai`/`human`）与任意适配器标识都可直接打开只读会话，无需管理员手动签发；会话默认档位 `read_only`、范围当前库、配额不限制、有效期无限制。人类后续通过管理入口提权或撤销。**TCP data 通道禁止匿名自助引导**：在 TCP data 连接上调用 `session.open` 返回 `invalid_request`（`details.reason = "tcp_bootstrap_disabled"`、`channel = "data"`、`transport = "tcp"`）；所有 TCP data 请求必须预先持有由本地或受保护的 admin 通道 `admin.session.issue`（或既有会话）签发的会话 token，匿名读取返回 `unauthenticated`/`missing_token`。
- **默认值**：会话默认档位 `read_only`；默认范围 `{"library_id": "<当前库 ID>"}`；`quota` 默认空（不限制），配置后在 data 通道执行，见 §6.4。签发时传入其他 `library_id` 返回 `out_of_scope`。有效期可有限或无限：`ttl_seconds = 0` 表示无限制（直到撤销）；有限范围 60–2592000，`admin.session.issue` 默认 86400，`admin.session.refresh` 默认 86400，`session.open` 固定无限制。`SessionInfo.never_expires = true` 表示无限制，此时 `expires_at` 为 RFC 3339 哨兵 `9999-12-31T23:59:59Z`。
- **鉴权失败**统一用 `unauthenticated`（不可重试），`details.reason` 区分：
  - `missing_token`：信封缺少 `token`；
  - `invalid_token`：token 无法识别或不属于该通道（例如把会话 token 发到 admin 通道，或把 `admin.token` 发到 data 通道）；
  - `session_expired`：会话已过 `expires_at`；
  - `session_revoked`：会话已撤销。
- **会话状态**：`active`、`expired`、`revoked`。`admin.session.set_tier` 立即生效；`admin.session.revoke` 后该 token 的所有后续调用立即失败（`unauthenticated` / `session_revoked`）。撤销一个会话不影响其他会话、Core 进程和后台任务。
- **最近使用时间**：data 通道会话在成功鉴权后更新 `sessions.last_used_at`（按 Core 业务时钟节流，每会话最多约每 60 秒写入一次；不写审计或事件）；admin 通道调用不更新该字段。`SessionInfo.last_used_at?` 返回该时间。
- **任务可见性与取消范围**：admin 通道可查看与取消全部任务；data 会话可查看自己创建的或库级可见（管理员创建且 `library_visible = true`）的任务，但 `jobs.cancel` 仅允许取消自己创建的任务。对 data 会话可见但非其所有的任务，`jobs.cancel` 返回 `out_of_scope`（`details.reason = "job_not_owned"`）；不可见或不存在的任务统一 `not_found`（`details = {}`），不泄露存在性。
- **管理方法边界**：`admin.*` 只能在 admin 通道调用。data 通道调用任何 `admin.*` 返回 `capability_required`（`details.required_channel = "admin"`，附 `method`），即使该会话档位很高。会话 token 不能签发、刷新、调档或撤销会话。
- **管理员主体**：admin 通道上的主体为 `{"kind": "human", "id": "local-admin"}`，拥有全部普通方法与全部管理方法（不受三档限制），但操作同样写审计。
- **`session.info`**（data/admin 都可用）：返回当前认证上下文，供 MCP 适配器与 CLI 判断主体和有效档位。data 通道返回对应会话及其档位；admin 通道返回 `is_admin: true`、`effective_tier: null`、`session: null`。

## 4. 能力矩阵与 required tier

三档为包含关系：`read_only` ⊂ `metadata_write` ⊂ `full_content_write`。管理员不属于三档。每次调用都在 Core 中按会话当前档位重新校验；`tools/list` 裁剪只影响上下文。

| 方法 | 通道 | 最低档位 | 幂等键 |
|---|---|---|---|
| `server.info` | data / admin | `read_only` | 忽略 |
| `session.open` | 仅 data（无需 token） | `read_only` | 忽略（不支持，提供即拒绝） |
| `session.info` | data / admin | `read_only` | 忽略 |
| `session.capabilities` | data / admin | `read_only` | 忽略 |
| `events.read` | data / admin | `read_only` | 忽略 |
| `events.watch` | data / admin | `read_only` | 忽略 |
| `assets.get` | data / admin | `read_only` | 忽略 |
| `assets.search` | data / admin | `read_only` | 忽略 |
| `assets.rights.get` | data / admin | `read_only` | 忽略 |
| `facets.list` | data / admin | `read_only` | 忽略 |
| `previews.get` | data / admin | `read_only` | 忽略 |
| `previews.read` | data / admin | `read_only` | 忽略 |
| `previews.timed` | data / admin | `read_only` | 忽略 |
| `previews.model` | data / admin | `read_only` | 忽略 |
| `content.read` | data / admin | `read_only` | 忽略 |
| `content.formats` | data / admin | `read_only` | 忽略 |
| `content.inspect` | data / admin | `read_only` | 忽略 |
| `content.units` | data / admin | `read_only` | 忽略 |
| `content.read_unit` | data / admin | `read_only` | 忽略 |
| `content.preview` | data / admin | `read_only` | 忽略 |
| `content.audition` | data / admin | `read_only` | 忽略 |
| `jobs.get` | data / admin | `read_only` | 忽略 |
| `assets.update_metadata` | data / admin | `metadata_write` | 支持 |
| `assets.revert_metadata` | data / admin | `metadata_write` | 支持 |
| `assets.review_metadata` | data / admin（仅人类主体） | `metadata_write` | 支持 |
| `assets.merge_metadata` | data / admin | `metadata_write` 或 admin | 支持 |
| `collections.list` | data / admin | `read_only` | 忽略 |
| `collections.update` | data / admin | `metadata_write` | 支持 |
| `jobs.list` | data / admin | `read_only` | 忽略 |
| `jobs.cancel` | data / admin | `read_only` | 忽略 |
| `candidates.create` | data / admin | `read_only` | 支持 |
| `candidates.get` | data / admin | `read_only` | 忽略 |
| `candidates.update` | data / admin | `read_only` | 支持 |
| `candidates.delete` | data / admin | `read_only` | 支持 |
| `candidates.list` | data / admin | `read_only` | 忽略 |
| `candidates.preview` | data / admin | `read_only` | 忽略 |
| `candidates.update_metadata` | data / admin | `metadata_write` | 支持 |
| `assets.find_similar` | data / admin | `read_only` | 忽略 |
| `assets.import.plan` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.import.commit` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.replace_content` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.trash` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.restore` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.restore_version` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.set_frame_structure` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.merge_frame_structure` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.move` | data / admin | `full_content_write` 或 admin | 支持 |
| `assets.frame_structure.detect` | data / admin | `full_content_write` 或 admin | 忽略 |
| `assets.export` | data / admin | `read_only` | 支持 |
| `deliveries.list` | data / admin | `read_only` | 忽略 |
| `deliveries.get` | data / admin | `read_only` | 忽略 |
| `assets.save_as` | data / admin | `full_content_write` 或 admin | 支持 |
| `approval.request` | data / admin | `read_only`（按动作校验权限与参数） | 支持 |
| `admin.approval.policy.get` | 仅 admin | 管理员 | 忽略 |
| `admin.approval.policy.set` | 仅 admin | 管理员 | 支持 |
| `admin.approval.list` | 仅 admin | 管理员 | 忽略 |
| `admin.approval.get` | 仅 admin | 管理员 | 忽略 |
| `admin.approval.decide` | 仅 admin | 管理员 | 支持 |
| `admin.approval.execute` | 仅 admin | 管理员 | 支持 |
| `admin.approval.revoke` | 仅 admin | 管理员 | 支持 |
| `admin.backup.create` | 仅 admin | 管理员 | 支持 |
| `admin.backup.verify` | 仅 admin | 管理员 | 忽略 |
| `admin.backup.restore` | 仅 admin | 管理员 | 支持 |
| `admin.maintenance.rebuild_index` | 仅 admin | 管理员 | 支持 |
| `admin.jobs.diagnose` | 仅 admin | 管理员 | 忽略 |
| `admin.rights.get` | 仅 admin | 管理员 | 忽略 |
| `admin.rights.revise` | 仅 admin | 管理员 | 支持 |
| `admin.rights.backfill` | 仅 admin | 管理员 | 支持 |
| `admin.rights.revert` | 仅 admin | 管理员 | 支持 |
| `admin.access.rule.get` | 仅 admin | 管理员 | 忽略 |
| `admin.access.rule.list` | 仅 admin | 管理员 | 忽略 |
| `admin.access.rule.set` | 仅 admin | 管理员 | 支持 |
| `admin.access.rule.delete` | 仅 admin | 管理员 | 支持 |
| `admin.transfer.preflight` | 仅 admin | 管理员 | 忽略 |
| `admin.transfer.export` | 仅 admin | 管理员 | 支持 |
| `admin.transfer.import` | 仅 admin | 管理员 | 支持 |
| `admin.transfer.finalize` | 仅 admin | 管理员 | 支持 |
| `admin.transfer.status` | 仅 admin | 管理员 | 忽略 |
| `admin.tenant.get` | 仅 admin | 管理员 | 忽略 |
| `admin.tenant.set` | 仅 admin | 管理员 | 支持 |
| `admin.tenant.stats` | 仅 admin | 管理员 | 忽略 |
| `admin.search_service.get` | 仅 admin | 管理员 | 忽略 |
| `admin.search_service.set` | 仅 admin | 管理员 | 支持 |
| `admin.search_service.sync` | 仅 admin | 管理员 | 支持 |
| `admin.conflict_decisions.list` | 仅 admin | 管理员 | 忽略 |
| `admin.upload_session.create` | 仅 admin | 管理员 | 支持 |
| `admin.upload_session.list` | 仅 admin | 管理员 | 忽略 |
| `admin.upload_session.put` | 仅 admin | 管理员 | 支持 |
| `admin.upload_session.seal` | 仅 admin | 管理员 | 支持 |
| `admin.upload_session.cancel` | 仅 admin | 管理员 | 支持 |
| `admin.retention.get` | 仅 admin | 管理员 | 忽略 |
| `admin.retention.set` | 仅 admin | 管理员 | 支持 |
| `admin.retention.purge` | 仅 admin | 管理员 | 支持 |
| `admin.media_index.submit` | 仅 admin | 管理员 | 支持 |
| `admin.trash.list` | 仅 admin | 管理员 | 忽略 |
| `analysis.coverage` | data / admin | `read_only` | 忽略 |
| `admin.analysis.provider.set` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.provider.list` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.provider.remove` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.settings.get` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.settings.set` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.policy.get` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.policy.list` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.policy.set` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.batch.preview` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.batch.submit` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.usage` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.capabilities` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.switch.preview` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.switch.submit` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.switch.activate` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.switch.rollback` | 仅 admin | 管理员 | 支持 |
| `admin.analysis.index.status` | 仅 admin | 管理员 | 忽略 |
| `admin.analysis.index.compare` | 仅 admin | 管理员 | 忽略（读操作但写用量/审计，可触发计费查询调用） |
| `admin.field_policy.get` | 仅 admin | 管理员 | 忽略 |
| `admin.field_policy.list` | 仅 admin | 管理员 | 忽略 |
| `admin.field_policy.set` | 仅 admin | 管理员 | 支持 |
| `admin.tag_promotion.get` | 仅 admin | 管理员 | 忽略 |
| `admin.tag_promotion.set` | 仅 admin | 管理员 | 支持 |
| `admin.tag_promotion.list` | 仅 admin | 管理员 | 忽略 |
| `admin.tag_promotion.revert` | 仅 admin | 管理员 | 支持 |
| `admin.controlled_terms.list` | 仅 admin | 管理员 | 忽略 |
| `admin.controlled_terms.set` | 仅 admin | 管理员 | 支持 |
| `admin.audit.read` | 仅 admin（读取本身写审计） | 管理员 | 忽略 |
| `admin.maintenance.gc` | 仅 admin | 管理员 | 支持 |
| `admin.maintenance.pause_derived` | 仅 admin | 管理员 | 支持 |
| `admin.maintenance.resume_derived` | 仅 admin | 管理员 | 支持 |
| `admin.maintenance.pause_index` | 仅 admin | 管理员 | 支持 |
| `admin.maintenance.resume_index` | 仅 admin | 管理员 | 支持 |
| `admin.*` | 仅 admin | 管理员 | 见各方法 |

admin 通道可用管理员主体执行上表中的普通方法（无需档位字段）。档位不足时返回 `capability_required`，`details` 至少含 `required_tier`、`present_tier`（管理员通道不返回此错误）和 `method`，不可重试；数据会话提档被拒时还附审批字段，见 §8.41。`deliveries.*` 向可见会话返回实际目标路径 `target_path`，不返回数据库行或库内路径；`admin.*` 仅可在 admin 通道调用。

## 5. 信封与错误

### 5.1 请求与响应

请求：

```json
{
  "protocol_version": "1",
  "id": "req-001",
  "method": "assets.get",
  "params": { "items": [{ "asset_id": "018f4c2a-0000-7000-8000-000000000001" }] },
  "token": "shiori_018f4c2a-0000-7000-8000-0000000000aa_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "idempotency_key": "optional-write-key"
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `protocol_version` | string | 必填，`"1"` |
| `id` | string | 必填，1–128 字符，连接内唯一 |
| `method` | string | 必填，方法名 |
| `params` | object | 省略时为 `{}` |
| `token` | string | 必填；data 通道为会话 token，admin 通道为 `admin.token` |
| `idempotency_key` | string | 写命令可选，1–128 字符，仅允许 `A-Za-z0-9._:-` |

成功响应与失败响应：

```json
{
  "protocol_version": "1",
  "id": "req-001",
  "ok": true,
  "result": { }
}
```

```json
{
  "protocol_version": "1",
  "id": "req-002",
  "ok": false,
  "error": {
    "code": "invalid_request",
    "message": "unknown field `sha256` in metadata patch",
    "retryable": false,
    "details": {
      "field": "sha256",
      "reason": "field_not_writable"
    }
  }
}
```

`ok = true` 时必须有 `result`、无 `error`；`ok = false` 时必须有 `error`、无 `result`。`error` 字段：

| 字段 | 说明 |
|---|---|
| `code` | 稳定错误码（小写 snake_case） |
| `message` | 面向调用方的简短描述，不含令牌、内部路径或未授权内容 |
| `retryable` | 原样重试同一请求是否可能成功；由错误码决定 |
| `details` | 对象；稳定字段见下表，可为 `{}` |

### 5.2 稳定错误码

| 错误码 | `retryable` | 含义 | 典型 `details` |
|---|---|---|---|
| `invalid_request` | false | 参数、字段、取值、结构或协议版本不合法，可修正后重发 | `reason`、`field`、`item_index`、`slot_index`、`rect` |
| `unauthenticated` | false | 缺少/无效令牌、会话过期或已撤销，或通道 token 类型错误 | `reason`（`missing_token` / `invalid_token` / `session_expired` / `session_revoked`） |
| `capability_required` | false | 会话档位不足，或 data 通道调用管理方法；需人类提权/换入口 | `required_tier`、`present_tier`、`required_channel`、`method` |
| `out_of_scope` | false | 超出库、范围、导入根或字段范围 | `reason`、`scope`、`field`、`allowed_kinds` |
| `not_found` | false | 资源、版本、帧、序列、预览、任务或草稿不存在，或对调用者不可见（不区分存在性） | `resource`（可选，不泄露越权存在性） |
| `stale_revision` | false | `expected_metadata_revision` 已过期；需重读当前状态后重试 | `current`（包含 `metadata_revision`、`metadata`） |
| `stale_version` | false | `expected_version` 已过期；需重读当前版本 | `current`（包含 `asset_id`、`current_version_id`、`version` 摘要） |
| `conflict` | false | 状态冲突（同幂等键异参、源文件已变化、草稿已完成、资源非活跃、派生暂停导致预览未就绪、人工值保护、集合重名、整体原子批次中止等） | `reason`、`current`（视场景）、`fields`、`failures` |
| `unsupported_type` | false | 资产类型、文件格式或帧结构模式不支持 | `reason`、`mime`、`mode` |
| `rate_limited` | true | 超出会话配额或限流；按 `retry_after_ms` 退避后原样重试 | `retry_after_ms`、`limit`（`max_requests_per_minute` / `max_requests_per_day` / `max_batch_size` / `max_content_bytes`） |
| `job_failed` | false | 任务失败（终态），带原因与可恢复信息 | `job_id`、`reason` |
| `internal` | false | 非预期内部错误；不盲目重试，记录诊断标识 | `incident_id`（可选） |

规则：

- 错误信息不泄露调用方无权知道的内容或存在性。对不可见任务、其他会话的草稿、不存在或已清除的资源统一返回 `not_found`，`message` 使用通用文案（例如 `"resource not found"`）。
- `stale_revision` / `stale_version` 的 `details.current` 返回调用方可读取的当前状态，便于合并或重读，不自动覆盖。
- 可重试仅 `rate_limited`；对同一请求的重放依赖幂等键而不是盲目重试。
- **审批相关附加字段与原因**：需要人工审批的拒绝在原有错误码与 `details.reason` 上追加 `approval_required: true`、`approval_action`、`approval_id`、`expires_at`（详见 §8.41）；未创建审批或不需要审批的拒绝不含这些字段。审批重试可能返回 `conflict`，`details.reason` 为 `approval_pending`、`approval_not_approved`、`approval_expired`、`approval_payload_mismatch`、`approval_preview_mismatch` 或 `approval_pending_limit`。新增稳定错误原因不新增错误码。

## 6. 并发、幂等与批量语义

### 6.1 幂等键

- **作用域**：`(principal, method, idempotency_key)`。principal 为会话 ID 或 admin 主体；不同会话使用相同键互不影响。
- **方法**：所有状态修改方法支持（见第 4 节表），除了 `admin.session.issue` 与 `session.open`（明文 token 只返回一次，无法重放；若提供 `idempotency_key` 返回 `invalid_request`，`details.reason = "idempotency_key_not_supported"`）。只读方法忽略该字段。`dry_run = true` 的请求不写入幂等结果，也不消耗键。
- **行为**：
  - 同键同参（对 `params` 做 JSON 规范化后比较）：返回首次成功的原结果（提交类返回同一个 `job_id`），不重复产生资产、版本或任务；
  - 同键异参：`conflict`，`details.reason = "idempotency_key_reused_with_different_params"`；
  - 并发同键同参：串行化后返回同一结果或同一 `job_id`，不会重复执行；
  - **保留期**：完成记录保留 24 小时（`IDEMPOTENCY_RETENTION_SECONDS = 86400`）；过期后同键视为新请求。失败请求不写入完成记录（除非错误码为 `job_failed` 等已提交任务终态；任务结果由其自身记录保留）。
- 所有非 `dry_run` 状态修改方法的成功顶层响应（包括批量结果全部 unchanged、partial 或逐项 failed 的顶层 `ok = true` 结果）都记录幂等结果，供同键同参重放返回原响应；请求级错误（顶层 `ok = false`）不记录。
- 有权威变更时，幂等记录与权威行、审计、outbox 在同一事务提交；没有权威变更的成功响应（例如全部 unchanged）以短事务仅写幂等记录，不产生额外审计或 outbox。`dry_run = true` 不记录幂等结果，也不消耗键。
- 幂等键检查先于参数对应的文件系统校验：同键同参重放即使外部目录随后被删除，仍返回首次成功结果；同键异参按 `conflict`（`idempotency_key_reused_with_different_params`）处理。

### 6.2 乐观并发

- 内容命令（`assets.replace_content`、`assets.set_frame_structure`、`assets.restore_version`）校验 `expected_version`；`assets.move` 逐项校验可选的 `expected_version` 和 `expected_placement`（不匹配分别返回 `stale_version` / `conflict` + `placement_changed`）；元数据命令（`assets.update_metadata`、`assets.revert_metadata`、`assets.review_metadata`、`assets.merge_metadata`）校验 `expected_metadata_revision`，`update_metadata` 并可附加 `expected_version`；`assets.merge_frame_structure` 校验 `expected_version_id`（不匹配 `stale_version`）并校验历史 `base_version_id`；`assets.merge_metadata` 的 `base_revision` 须在 1–当前修订内（否则 `invalid_request`）；`collections.update` 的集合级操作可携带集合的 `expected_revision`。`assets.trash` / `assets.restore` 的逐项条目可携带可选的 `expected_version`，提供时同样校验；`assets.restore` 还检查恢复目标位置与活跃资产的位置冲突（`conflict` / `placement_conflict`）。`admin.retention.purge` 逐项可携带 `expected_version`。
- 不匹配返回 `stale_version` / `stale_revision` 与当前状态，不修改任何权威状态。
- 批量项彼此独立：一项冲突不阻止其他项成功；顶层返回 `status: "succeeded" | "partial" | "failed"`、`success_count`、`failure_count`，每项带 `ok` 与 `error`。
- **显式整体原子**：`assets.update_metadata`、`assets.revert_metadata`、`assets.review_metadata` 与 `collections.update` 接受可选 `atomic: bool`（默认 `false`）。`atomic = true` 时全部条目在同一事务内校验，任一条目失败则不写入任何条目、不递增任何修订，顶层返回 `conflict`（`details.reason = "atomic_batch_aborted"`，`details.failures = [{item_index, asset_id?, error}]` 按 `item_index` 升序列出全部失败条目，`error` 为与逐项模式完全一致的 `ApiError`；`collections.update` 的条目以 `collection_id?` 代替 `asset_id?`）。dry_run = true 时 `atomic` 不产生额外效果。

### 6.3 批量上限与顺序

- 批量方法（`assets.get`、`assets.update_metadata`、`assets.revert_metadata`、`assets.review_metadata`、`assets.trash`、`assets.restore`、`assets.move`、`assets.export`、`candidates.update_metadata`、`admin.retention.purge`）`items` 长度 1–100；`collections.update` 的 `operations` 长度 1–100，其中成员操作的 `asset_ids` 长度 1–100；`assets.import.plan` 的 manifest `items` 长度 1–100。超限返回 `invalid_request`（`details.reason = "batch_too_large"`，附 `max_items`）。
- 结果 `items` 与请求 `items` 按相同顺序一一对应，逐项错误使用完整 `ApiError` 对象。空的 `items` 返回 `invalid_request`（`details.reason = "empty_batch"`）。
- 逐项处理按请求顺序进行，同一请求中重复的 `asset_id` 按出现顺序各自处理；后项看到前项产生的权威状态变化（位置占用、元数据修订、生命周期、成员关系、标签归属等）。
- `dry_run = true` 时在上述顺序上使用事务内虚拟状态模拟前项效果并在结束时整体回滚（不提交权威状态、审计、outbox、事件或幂等记录）；因此逐项判定、冲突与计数与随后相同前置条件的正式提交一致，但各条目的 `metadata_revision`/`metadata` 等快照仍按该条目自身应用前状态返回。

### 6.4 会话配额与限流

- **执行范围**：`quota` 仅在 data 通道按会话执行；admin 通道不受会话配额限制。配额在请求完成鉴权、范围与三档能力检查之后、进入具体方法处理之前检查；被鉴权或权限检查拒绝的请求不计入请求速率计数。未配置的配额字段为空，表示不限制。
- **请求速率**：data 通道所有通过鉴权与权限检查的方法调用都计入该会话的全局请求计数，包括 MCP 适配器内部发起的调用：`initialize`/`tools/list` 各一次 `session.info`，已知工具 `tools/call` 先一次 `session.info` 再执行映射方法，`get_previews` 依次调用 `previews.get` 与 `previews.read`；管理员或调用方配置会话配额时需计入这些内部与多步调用。`max_requests_per_minute` 与 `max_requests_per_day` 分别使用按 UTC 对齐的 1 分钟与 1 天固定窗口；计数器保存在 Core 进程内存中，按 `session_id` 隔离，并发安全，Core 重启后重置。超限返回 `rate_limited`（`retryable = true`），`details.limit` 为 `max_requests_per_minute` 或 `max_requests_per_day`，`details.retry_after_ms` 为当前窗口剩余毫秒数（非负）。被 `max_batch_size` 或 `max_content_bytes` 拒绝的请求与超限请求均不增加计数；先校验不增加计数的批量/内容配额，再原子检查并计入请求速率。
- **批量大小**：配置 `max_batch_size` 时，批量入口（`assets.get`、`assets.update_metadata`、`assets.revert_metadata`、`assets.review_metadata`、`assets.trash`、`assets.restore`、`assets.move`、`assets.export`、`candidates.update_metadata`、`admin.retention.purge` 的 `items`，`collections.update` 的 `operations`，以及 `assets.import.plan` 的 `manifest.items`）长度超过该值时在方法参数处理前返回 `rate_limited`，`details.limit = "max_batch_size"`、`details.retry_after_ms = 0`。单条 `invalid_request`/`batch_too_large` 上限（100）仍独立适用。
- **内容读取**：配置 `max_content_bytes` 时，`content.read` 的有效 `max_bytes`（显式值或默认 4 MiB）超过该配额即返回 `rate_limited`（`details.limit = "max_content_bytes"`、`details.retry_after_ms = 0`），不执行读取，也不静默裁剪到配额；未超过配额时按 `offset`/`max_bytes` 正常读取并可能因 `max_bytes` 小于剩余内容而标记 `truncated = true`。因此配额低于默认值时，未显式传 `max_bytes` 的默认读取也会被拒绝。
- 配额失败统一使用 `rate_limited` 错误码；现有其他错误码均保持 `retryable = false`。

## 7. 数据模型与存储语义

### 7.1 权威实体

- **Asset**：稳定 UUID；`asset_class` 引用注册表 `asset_classes`（本阶段 `static_image` | `frame_sequence` | `document` | `timed_media` | `model` | `bundle` | `opaque`，其中 `supported` 类别为静态图、帧序列、文档、压缩包与不透明，`timed_media`/`model` 为后续阶段保留）；生命周期、位置（默认根 `/`）、当前版本、`metadata_revision`、创建/更新时间。Asset 身份不随内容或位置变化。非根 `placement.path` 在活跃资产间唯一；移入回收站释放位置占用，恢复时按当前活跃资产重新检查冲突。
- **Version**：不可变快照，UUID、`version_number`（每个资产从 1 递增）、`origin`（`import` | `replace_content` | `restore` | `structure_update`）、创建者、文件引用、技术事实、FrameMap、Sequence 列表、`default_sequence`。源文件或任何帧结构/播放语义变化都创建新版本，即使 Blob 相同；`structure_update` 复用当前版本的 FileRef/Blob，`restore` 复制指定历史版本的 FileRef/Blob 与结构为新版本；旧版本永久可读直到资产被物理清除。
- **FileRef**：版本内文件角色（`primary`、`attachment`、`atlas_metadata`、`texture`、`skeleton`、`other`，阶段 5.1 增加 `manifest`、`subtitle`、`model`、`material`、`animation`、`motion`、`expression`）、该角色的 0 起始 `ordinal`、显示名、MIME、Blob SHA-256、字节数、可选包内相对路径 `relative_path`（旧行为省略/NULL；非 PNG 文件包写入规范化源相对路径）及可选 `technical_facts`（该文件的完整技术事实；新版本对每个 FileRef 填写，旧版本可省略）。非图像文件技术事实使用真实 MIME/大小/哈希与中性零几何。每个版本必有一个 `primary` FileRef（ordinal 0）；除 `primary` 外角色可重复，身份唯一性按 `(role, ordinal)`，持久化表 `version_file_refs` 主键为 `(version_id, role, ordinal)`（另存请求顺序 `position`）。`file_refs` 顺序固定为 `primary` 在前，其余按请求 `files` 顺序。多文件版本由 `files` 提供附加 FileRef（角色不得为 `primary`，按角色在 `files` 中的出现顺序分配 0 起始 ordinal），主文件仍由 `source` 提供。
- **Blob**：按 SHA-256 内容寻址、不可变。相同字节跨资产/版本只保存一份。引用来自 FileRef。
- **FrameMap**：模式 `single` / `grid` / `explicit` / `files` / `none`；`none` 仅用于无帧资产（文档/压缩包/不透明等），其 `frames` 为空、`slot_count = 0`、无序列，帧/图像事实过滤对其视为未知而排除。`single` 生成覆盖整图的单帧 `f00`（`empty: false`），不含 Sequence；`grid` 将规则网格规范化为显式帧列表并保留网格描述；`explicit` 由显式帧列表描述不规则图集；`files` 由显式帧列表引用多文件角色的帧。每个 FrameView 含 `key`、`index`（槽位顺序，0 起始）、`source_file`（FileRef 角色）、`source_file_ordinal`（该角色 ordinal，默认 0，0 时省略）、`rect`（源文件像素矩形，左上原点）、`empty`、可选 `rotated`（显式 false 归一化为省略）/`trim`/`source_size`/`pivot`。空帧是已确认槽位，始终保留。
- **ContentProfile / ContentUnit**：`content_profiles` 与 `content_units` 是绑定不可变版本的派生缓存；profile 记录格式/子类型、解析器与工具版本、解析/预览状态、统计、警告、依赖与限制；unit 记录确定性 `unit_id`、文件来源、种类、稳定定位符 JSON（页/段落/行/单元格/时间码/条目/文本元素等）、文本及 SHA-256 与顺序。未知格式为 `opaque` 且 `parse_state = unsupported` 并返回能力信息；缺外部工具为 `tool_missing`。两表在备份恢复时清空并按权威文件包懒重建，索引重建修复缺失内容派生。
- **Sequence**：`name`、有序 `frames`（帧键列表，允许重复以表达停留）、且必须且只能提供 `fps` 或 `frame_durations_ms` 之一、`loop`、可选 `pivot`。`fps` 为正有限数且 ≤ 1000；`frame_durations_ms` 与 `frames` 等长且每个时长 > 0。`default_sequence` 选名为 `default` 的序列，否则为第一条序列；静态图没有序列。
- **帧数语义**：`slot_count` = FrameMap 槽位数（含空槽）；`empty_slot_count` = `empty: true` 的槽位数；`playback_frame_count` = 所选 Sequence 的 `frames` 长度（可包含空帧）。`cell_width`/`cell_height` 在 `single`（等于源图尺寸）或全部帧的未裁边显示尺寸（`source_size`，否则旋转后的 `rect` 尺寸）相同时已知，否则未知。`frame_structure_summary` 由默认序列得出 `playback_frame_count`、`fps?`、`frame_durations_ms?`、`loop?`、`total_duration_ms?`（FPS 序列为 `playback_frame_count * 1000 / fps`，逐帧时长序列为时长之和）和 `default_sequence?`。
- **技术事实**：`mime`、`size_bytes`、`sha256`、`source_width`、`source_height`、`has_alpha_channel`、`total_pixel_count`、`transparent_pixel_count`、`is_fully_opaque`。版本级 `technical_facts` 始终描述 `primary` 文件（保持单文件版本语义）；其他文件的技术事实在对应 `FileRefView.technical_facts` 中给出。`has_alpha_channel` 表示源格式含 Alpha 通道或 tRNS 透明信息；`transparent_pixel_count` 按解码为 RGBA8 后 Alpha < 255 的像素数计算；`is_fully_opaque` 当且仅当 `transparent_pixel_count == 0`。技术事实只由 Core 计算，`metadata_write` 不可修改。检索过滤 `width`/`height`/`mime`/`transparent`/`has_alpha_channel` 按版本级 `technical_facts`（即 `primary` 文件）判定，不跨文件聚合；`cell_size` 按 FrameMap 帧的未裁边显示尺寸判定。
- **元数据**：权威描述字段 `title`、`summary`、`description`、`category`、`series`、`applicable_scenes`、`avoid_scenes`、`notes`、`tags`、`relations`（资产关系，`[{kind, asset_id}]`，`kind` 取 `variant_of`/`alternative_to`/`references`/`derived_from`）与 `collections`（集合成员 ID 列表，只经 `collections.update` 修改）。`metadata_revision` 从 1 起；导入创建修订 1；内容写（回收站/恢复）不改变修订号，换版仅在失效基于旧版本晋升的标签或基于旧版本的 AI 描述性字段时递增（§8.29、§8.12/§8.33/§8.35）；每次有效元数据写入（含集合成员变化、标签自动晋升及其回滚/失效、换版字段失效）+1 并追加修订历史。每个字段记录 `FieldSource`（`kind`: `import`/`ai`/`human`/`admin`/`system`，`written_at`，可选 `principal_id`/`session_id`/`adapter`/`based_on_version_id`，`review_status`: `unreviewed`/`accepted`，可选 `reviewed_at`/`reviewer_id`/`policy`/`promotion_batch`）。`kind = "ai"` 的非 `tags` 描述性字段绑定其依据的 `based_on_version_id`（缺失视为绑定写入时版本）：资产换版时由 Core 写新修订清为空缺，字段来源改为 `system`/`policy = "version_invalidate"`/`based_on_version_id = 新版本`/`accepted`，旧修订保留历史；`human`/`admin`/`import` 字段按资产级保留。历史条目记录 `field`、`before`、`after`（缺失值为 `null`），固定字段顺序为 `title, summary, description, category, series, applicable_scenes, avoid_scenes, notes, tags, relations`（集合成员变化的历史条目字段名为 `collections`）。
- **标签归一化**：写入的标签（`tags_add`、`tags_remove` 与导入 manifest 的 `tags`）先 trim；与某条受控词表别名完全相同（ASCII 大小写不敏感）时替换为该词的规范名称，否则保持原样。`SearchFilters.tags`、`tags` facet 与标签自动晋升使用同一归一化。
- **字段策略与人工值保护**：10 个描述性字段（固定顺序 `title, summary, description, category, series, applicable_scenes, avoid_scenes, notes, tags, relations`）各有库级策略（§8.27）；`restricted` 字段只允许 `allowed_kinds` 中的主体类型或管理员通道写入，其余 data 通道调用按 `out_of_scope`/`field_restricted` 拒绝。data 通道的 AI 主体不能改写当前来源为 `human`/`admin` 且已有值的字段（`conflict`/`human_value_protected`）。技术事实、权限、审计与生命周期只经专用路径维护。
- **集合与关系**：Collection 是带 `revision` 的虚拟集合（`collections` 表），成员关系保存在 `collection_members`；集合与成员关系是元数据，不改变资产位置、版本、生命周期与访问范围。回收站资产保留成员关系（不计入 `member_count` 与检索）；物理清除时删除其成员关系。
- **生命周期**：`active` → `trashed` → `purged`。API 不返回 `purged` 资产（查询为 `not_found`，生命周期批量方法可带 `details.reason = "asset_purged"` 区分已清除条目）。移入回收站时记录 `trashed_at` 与 `trashed_at_epoch`，`purge_after = trashed_at + trash_retention_seconds`（默认 7 天/604800 秒）；恢复清除这些字段并回到 `active`。管理员可读取/调整 `trash_retention_seconds`（0–31536000 秒）；调整后按 `trashed_at_epoch + 新期限` 重算所有 `trashed` 资产的 `purge_after`/`purge_after_epoch`。管理员也可提前清除指定资产。物理清除由保留策略或管理员维护执行，不在三档能力内。管理员可通过 §8.45 `admin.trash.list` 分页查看回收站资产。
- **Placement**：默认 `{"path": "/"}`。路径必须是规范化的绝对库内路径：以 `/` 开头，`/` 本身或由一个或多个非空段组成，无 `..`/`.` 段、无重复 `/`、无反斜杠/NUL/控制字符、非根路径不以 `/` 结尾；总长 ≤1024 字符、段数 ≤64。非根路径在活跃资产间唯一；层级命名空间按需隐式存在，无需单独创建。Collection/Tag 属于元数据，不参与访问控制。
- **UploadSession**：管理员创建的受控一次性上传。字段 `upload_id`、可选绑定的 `session_id?`（省略表示 admin 所有，不绑定数据会话）、`target_placement`（默认 `/`，导入条目的默认/边界目标位置）、状态（`open`/`sealed`/`consumed`/`cancelled`）、创建/过期/封存/消耗时间与文件清单 `{path, size_bytes, sha256?}`。暂存文件位于库内 `tmp/uploads/<upload_id>/`，由 Core 写入；整体数据不进入 Blob 仓库，封存时逐文件校验哈希与大小。`sealed` 后可由绑定会话（仅限与其 `session_id` 相同的上传会话；admin 所有的上传会话对 data 通道不可用）或管理员通道（可使用任意上传会话，包括 admin 所有）在 `assets.import.plan`、`assets.replace_content`、`assets.frame_structure.detect` 中作为受控来源使用；导入 `commit` 或替换成功时标记 `consumed` 并绑定作业/版本，关联导入作业终态、取消或过期后由维护周期清理行与暂存文件。过期未使用、取消、上传中断残留的文件均可清理。
- **导出目标与历史兼容**：输出根实体与会话输出授权已取消，`assets.export` 直接接收绝对目标目录 `target_dir`（不得位于素材库/运行时目录内）。schema v14 的旧 `output_roots`/`session_output_roots` 表及 `export_deliveries` 的 `root_id`/`target_relative_path` 列作为历史兼容保留，不存在对应管理 API 或授权语义；新交付使用空的 `root_id` 并把目标路径写入 `target_path`（`target_relative_path` 仅作为旧唯一约束的历史占位，不对外暴露）。
- **ExportDelivery / ExportDeliveryItem**：每次 `assets.export` 创建一条交付记录（`delivery_id`、唯一 `job_id`、`owner_kind`、`owner_session_id?`、绝对目标目录 `target_path`、状态 `queued`/`running`/`delivered`/`failed`、`manifest_schema`/`manifest_sha256`/`manifest_size_bytes`/`manifest_json`、`processor_id`/`processor_version`、`item_count`、`output_count`、`total_bytes`、时间戳与 `error_json`）；同一 `target_path` 不产生两条交付。逐项记录保存在 `export_delivery_items`（`delivery_id`、`item_index`、`asset_id`、`version_id`、绑定当前版本标志、规范化选择、状态、输出计数/字节与错误）。交付记录与清单是权威事实，不因目标目录后续变化而删除历史。
- **AssetDerivation**：`asset_derivations` 每个子资产一行（主键 `child_asset_id`）：`source_asset_id`、`source_version_id`、规范化 `selection_json`、`processor_id`/`processor_version`（另存为 `shiori-save-as` v1）、规范化 `params_json`、可选 `source_delivery_id`/`source_delivery_item_index`、`created_at`。子资产的初始版本 `origin` 仍使用既有枚举 `import`；来源由该行、`derived_from` 关系与审计共同记录，不修改 `asset_versions` 主表。
- **Approval**：`approvals` 记录人工审批（`approval_id`、`action`、请求者 `requester_kind`/`requester_session_id?`/`requester_principal_id`、`target_session_id?`、`params_json`、`payload_digest`、`preview_digest`、状态 `pending`/`approved`/`denied`/`expired`/`revoked`/`consumed`、`created_at`、`expires_at`、`expires_epoch`、决定/执行/撤销时间与操作者、决定/撤销原因、执行结果/错误 JSON）。`settings` 键 `approval_policy` 保存策略 `{"bulk_delete_threshold":10,"approval_ttl_seconds":3600,"restricted_field_approval":true,"max_pending_per_session":20}`。审批绑定主体、动作、规范化参数和当前状态预览摘要；只能由 admin 通道批准/执行/撤销，数据会话只能请求或在拒绝后按 `approval_id` 重试绑定操作。
- **Derived**：预览、索引、缓存均记录来源 `version_id`、处理器标识与版本、生成时间，位于 `derived/`，删除后可重建。当前版本的检索/展示只使用当前版本派生数据；旧版本派生数据只服务旧版本。备份与恢复不备份派生层；恢复后派生层清空并按权威状态重建。

### 7.2 Blob 暂存与校验

1. 在 `tmp/` 中创建唯一临时文件（同一文件系统），流式复制源字节；核对长度与 SHA-256，按 PNG 规范校验格式、尺寸上限、解压后的像素上限。
2. 将临时文件原子重命名到 `blobs/<aa>/<bb>/<sha256>`（先创建目录）；已存在且校验合格的 Blob 可直接复用，不重复写。全部在数据库事务之外完成。
3. 事务提交权威引用后 Blob 才成为可达内容；失败遗留的孤立 Blob 由 GC 清理。暂存和“待提交引用”受保护，GC 不得删除。
4. GC 条件：Blob 无任何 FileRef 引用、文件年龄 ≥ 保留期（`admin.maintenance.gc` 的 `min_age_seconds`，默认 0；保留策略任务自动 GC 默认使用 0 并做合理节流）、且不受在途暂存/待提交事务、备份快照或导出暂存保护；`tmp/` 中超过同一年龄阈值的残留文件可清理。物理删除在确认引用计数与在途保护后执行；删除成功后同步删除其 `blobs` 元数据行，但删除元数据的最终事务会再次确认无有效（非 `purged` 资产）FileRef 引用，若期间并发提交了同内容的新引用则保留该行；删除失败保留下次清理。进行中的 `admin.backup.create` 对其快照引用的 Blob 实施保护；并发的物理清除/GC 跳过受保护 Blob（`admin.retention.purge` 可先提交权威 `purged` 状态，把物理删除延迟到保护结束后的 GC）。导出在目标父目录使用的 `.shiori-export-<delivery_id>.tmp` 暂存目录与库内导出任务派生目录由任务失败/完成清理；`admin.maintenance.gc` 与自动维护周期按交付记录的目标路径清理终态交付对应的暂存目录与终态任务派生目录（活动中的交付受保护）。
5. 保留策略由后台 worker 周期执行：到期回收站资产先在权威事务中提交 `purged`、审计、outbox 与事件，事务提交后再执行与 `admin.maintenance.gc` 相同的物理 GC；过期 `open` 草稿及其预览文件也在维护周期中清理（不受鉴权上下文影响）。`committed` 草稿在关联任务未终态（`queued`/`running` 或待恢复）时保留以支持任务恢复；关联任务到达终态（`succeeded`/`partial`/`failed`/`cancelled`）后，维护周期清理该草稿及其残留的草稿预览记录与文件。过期、取消或关联导入作业已终态的受控上传会话同样在维护周期及 `admin.maintenance.gc` 中清理其记录与 `tmp/uploads/<upload_id>/` 目录。
6. **备份与恢复的快照/暂存**：`admin.backup.create` 先在目标父目录同文件系统暂存目录写入一致的 SQLite 快照、`library.json`、快照引用的 Blob 与最后生成的规范化 `backup.json`，fsync 后原子改名为目标（不覆盖已存在目标）；失败或校验不符清理暂存、不留下目标。`admin.backup.restore` 在目标父目录同文件系统暂存目录解包校验、向前迁移并完成恢复后处理，fsync 后原子改名为全新目标目录；失败清理暂存、不影响当前库与目标路径。

### 7.3 事务、审计、outbox 与事件

- 每个权威变更在单个 SQLite 事务中完成：权限/状态检查、冲突检查、幂等结果、权威行、审计、outbox、事件行（单调 `seq`）。任何权威行、审计和 outbox 要么一起提交，要么一起回滚。
- 审计只追加，记录主体、会话、请求 ID、命令、资源、前后版本/修订、差异摘要、结果与时间；不记录 token 或未授权内容。
- outbox 驱动派生处理（预览、索引）；事件流带单调 `seq` 供 `events.read` 游标读取。派生消费者按 `seq` 幂等重放；启动时重放未确认 outbox。暂停派生只停止消费者与后台派生任务，不阻塞权威命令和只读查询。
- 数据库事务与全局锁内不得做解码、转码、PNG 编码、模型调用或外部进程调用；这些在事务外完成。

### 7.4 任务

- 长操作（`assets.import.commit`、`analysis_batch`、`assets.export`、`assets.save_as`）先在短事务中持久化 `queued` 任务并返回 `job_id`。
- 状态：`queued` → `running` → 终态 `succeeded` | `partial` | `failed` | `cancelled`。`succeeded` 表示全部条目成功；`partial` 表示有成功也有失败；`failed` 表示没有条目成功或任务级失败；终态不再改变。`progress.completed` 为已处理条目数（成功+失败），`total` 为条目数。`assets.export` 与 `assets.save_as` 为单次原子交付：任一必需步骤失败时任务为 `failed`（不产生部分成功结果），不进入 `partial`。
- 重试：任务记录 `attempts`。意外 I/O/内部失败最多尝试 3 次（带退避）；确定性失败（源文件变化、不支持、越界等）直接写入条目错误，不盲目重试。重启后恢复中断任务：已完成条目（与其资产在同事务提交的条目结果）跳过，未完成条目继续；Blob 暂存幂等。
- 任务级失败时 `JobView.error` 使用 `job_failed`（`details.job_id`、`reason`）；部分失败时 `error` 为空，失败原因在各条目的 `error` 中。任务结果一经终态固定。

### 7.5 故障注入测试点

测试/验收通过环境变量注入崩溃点；仅当**调试构建**（`cfg!(debug_assertions)`，即 cargo dev/test 构建）且同时设置 `SHIORI_ALLOW_TEST_FAULTS=1` 时 Core 才识别，否则忽略。`release` 构建忽略所有测试环境变量，包括 `SHIORI_TEST_FAULT_POINTS`、`SHIORI_TEST_DERIVED_DELAY_MS`、测试用 Blob 延迟开关与测试处理器选择/禁用开关；`test_support` 模块在所有构建保留公开 API，但 release 构建下写入夹具函数返回禁用错误、处理器测试钩子为空操作且绝不访问数据库或权威状态，仅调试构建提供真实实现。`SHIORI_TEST_FAULT_POINTS` 为逗号分隔的点名列表，触发时 Core 立即异常终止（相当于断电），用于验证恢复：

| 点名 | 崩溃位置 | 重启后预期 |
|---|---|---|
| `import.after_blob_staged_before_tx` | Blob 已原子落位、权威事务尚未开始 | 资产查询为空；孤立 Blob 在满足 GC 条件后被清理 |
| `tx.after_authority_writes_before_commit` | 事务内权威行、审计、outbox、幂等结果已写，尚未提交 | 全部回滚，无半写状态 |
| `response.after_commit_before_send` | 事务已提交，成功响应尚未发送 | 同键同参重试返回原结果或同一 `job_id`，业务变更只发生一次 |
| `derived.after_output_write_before_ack` | Worker 写完派生文件，outbox 确认尚未提交 | 重放后只有一份有效输出，预览/索引条数不重复 |
| `export.after_staging_before_rename` | 导出产物与清单已写入目标父目录暂存目录且已 fsync，尚未改名发布 | 目标目录不存在；重试清理暂存并重建，不留下部分结果 |
| `export.after_rename_before_delivery_commit` | 暂存目录已原子改名为目标，交付记录仍为 `running` | 重启恢复校验目标 `manifest.json` 与全部产物哈希；一致则补记 `delivered`，不一致失败为 `target_mismatch` |
| `backup.after_staging_before_rename` | 备份内容已写入目标父目录暂存目录且已 fsync，尚未改名 | 目标路径不存在；重试清理暂存并重建，不留半成品 |
| `restore.after_staging_before_rename` | 恢复库已在目标父目录暂存目录完成迁移与恢复后处理，尚未改名 | 目标路径不存在；重试清理暂存，当前库不受影响 |

`SHIORI_TEST_DERIVED_DELAY_MS`（派生处理人为延迟，用于验证慢任务在数据库事务外执行）与测试处理器覆盖（`SHIORI_TEST_PREVIEW_PROCESSORS`、`SHIORI_TEST_DISABLE_DEFAULT_PROCESSOR` 等）遵循同一门控：仅调试构建且 `SHIORI_ALLOW_TEST_FAULTS=1` 时生效。导出测试钩子 `SHIORI_TEST_EXPORT_STAGE_DELAY_MS`（产物生成与清单保存后、暂存前延迟）、`SHIORI_TEST_EXPORT_PROCESSOR_DELAY_MS`（逐项处理器执行期间延迟）、`SHIORI_TEST_EXPORT_PROCESSOR_STEP_MS`（测试用确定性逐项处理器耗时步进，替代真实耗时用于跨重试预算断言）与 `SHIORI_TEST_EXPORT_PROCESSOR_TIMEOUT_MS`（覆盖处理器执行时限）同样遵循该门控，release 构建忽略。分析测试钩子 `SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS`、`SHIORI_TEST_ANALYSIS_PREPARE_DELAY_MS`、`SHIORI_TEST_ANALYSIS_PANIC`、`SHIORI_TEST_ANALYSIS_SPAWN_FAIL` 与 `SHIORI_TEST_HTTP_TIMEOUT_MS` 同样遵循该门控，release 构建忽略。

**可控测试时钟（§7.5）**：`SHIORI_TEST_CLOCK_RFC3339` 为 RFC 3339 UTC 时间（例如 `2026-12-17T01:30:00Z`）。仅当调试构建（`cfg!(debug_assertions)`）且 `SHIORI_ALLOW_TEST_FAULTS=1` 时 Core 才把它作为所有业务时间（`now_rfc3339`、`now_epoch`、`now_millis`、保留期、引用过期、会话过期、预算日界和定时窗口）的唯一来源；`release` 构建从不读取或采用该变量。测试通过修改环境变量并重启 Core 跨越时间窗、日界与保留期。真实等待/轮询循环仍使用进程单调时钟，不受固定业务时钟影响。

## 7.6 分析派生存储、调度与失效

- **存储实体（schema v16；分析实体自 v6 起，v16 增加模型切换与索引代次，v20 增加 `transcription` 与 `media_index_state`）**：
  - `analysis_settings`（单行）：`timezone`（`UTC`/`Z` 或固定偏移 `±HH:MM`，范围 `-12:00`..`+14:00`，默认 `UTC`）、`daily_budget_cents`（默认 `0`，只允许零费用调用；非零费用调用在 `daily_budget_cents = 0` 时不可派发）、`max_concurrency`（默认 `1`，必须 ≥ 1）。库级共享。
  - `analysis_providers`：`provider_id`、`kind`（仅 `http_json`）、`endpoint`、`model`、`version`、`capabilities_json`、`cost_cents_per_call`、`api_key_env`（环境变量名，不保存值）、`enabled`、时间戳，以及部署局部性 `deployment`（`external`/`local`/`hybrid`，默认 `external`）、`local_capabilities_json`（默认 `[]`，仅 hybrid 可非空且须为 capabilities 子集）与 `shared_image_text_space`（默认 false，仅同时声明 `text_embedding` 与 `visual_embedding` 时可为 true）。任务局部性：external 全部外部；local 全部本地；hybrid 中属于 `local_capabilities` 的任务本地；读时 `query_embedding` 按模态映射到 `text_embedding`/`visual_embedding`，`multimodal_rerank` 跟随 `visual_embedding`。
  - `analysis_policies`：每个 `task_kind` 一行，`enabled`、`trigger`（`auto`/`manual`/`scheduled`）、`windows_json`、`provider_id`、`outbound_authorized`。默认：`semantic_analysis` `{enabled:true, trigger:"manual", provider_id:null, outbound_authorized:false}`；`text_embedding` 与 `visual_embedding` `{enabled:false, trigger:"auto", provider_id:null, outbound_authorized:false}`；`ocr` `{enabled:false, trigger:"manual", provider_id:null, outbound_authorized:false}`；`transcription` `{enabled:false, trigger:"manual", provider_id:null, outbound_authorized:false}`（schema v20）。
  - `analysis_units`：工作单元身份 `(task_kind, asset_id, version_id, frame_key)`。`text_embedding` 为资产级单元（`frame_key` 为空字符串）；`semantic_analysis` 对可单次完整分析（目标帧数 ≤ 64 且现有预览布局可容纳）的版本为资产级单元（`frame_key = ""`），对长序列/超布局序列按分段计划每段 1 个单元（`frame_key = "seg:{index:04}"`）；帧级任务（`visual_embedding`、`ocr`）按适用帧键各 1 个单元；记录 `input_digest`、`trigger`（`auto`/`manual`/`scheduled`，记录入队来源；时间窗判定使用当前策略 `trigger` 而非该历史值）、`status`（`queued`/`running`/`succeeded`/`failed`/`unknown`/`skipped`）、`wait_reason`、`attempts`、`error_json`、`provider_id`/`model`/`model_version`（最近一次成功或派发目标）、`provider_pinned`（0 普通单元 / 1 固定目标单元，默认 0）、`job_id?` 与时间戳。`idx_analysis_units_active_target` 与 `idx_analysis_units_queued_scope` 唯一索引均包含规范 `COALESCE(provider_id,)`、`COALESCE(model,)`、`COALESCE(model_version,)` 与 `provider_pinned`，使同一输入可在新旧模型空间和普通/切换批次并存。
  - `analysis_results`（语义建议与 OCR 帧区域结果）与 `analysis_vectors`（文本/视觉向量）主键均为 `(task_kind, asset_id, version_id, frame_key, input_digest, provider_id, model, model_version)`；结果/向量只写入派生层并保留旧键记录，从不自动修改权威元数据；键中的 provider/model/version 决定所属向量空间，仅匹配当前活跃索引代次（或当前策略解析结果）身份的记录参与查询、覆盖和复用。语义单段结果 `frame_key = ""`，长序列分段结果 `frame_key = "seg:{index:04}"`；`result_json` 记录摘要/描述/标签/场景/阶段提示/`confidence`、实际看过的 `frames_seen` 与相对完整目标帧序列的连续覆盖区间 `coverage_intervals:[{start_index,end_index,start_frame_key,end_frame_key,frame_count}]`，列保留 provider/model/version/`input_digest`。OCR 结果 `result_json` 记录 `frame_key`、区域数组 `[{text, region:{x,y,width,height}, confidence?}]` 与 `frames_seen`。向量存 `dimensions` 与 `vector_json`（JSON 数组，f32 有限值）。
  - `analysis_usage` 用量台账：`day`（库本地日期 `YYYY-MM-DD`）、`job_id?`、`task_kind`、`asset_id?`、`version_id?`、`frame_key?`、`provider_id`、`model`、`model_version`、`input_digest`、`cost_cents`、`status`（`reserved`/`succeeded`/`failed`/`unknown`/`cancelled`）、`created_at`、`settled_at?`、`failure_reason?`、`external`（1 外部调用 / 0 本地调用，默认 1）。`reserved` 占用预算与并发名额；`succeeded`/`failed`/`unknown` 计入当日 `spent_cents`；`cancelled`（未发起 HTTP 调用即释放）不计入花费。仅 Core 发起的 provider 调用进入台账；客户端自行完成标注不产生费用。
  - `analysis_outbound_log`：出域调用日志（时间、任务、资产/版本/帧、provider/model/version、`input_digest`、endpoint、HTTP 状态、结果、错误原因、耗时、请求/响应字节数与 `external` 标志（默认 1，本地调用为 0））；不含原始内容、请求体、响应体、API key 或 token。读时调用条目使用 `task_kind = "query_embedding"` 或 `"multimodal_rerank"`，`job_id`/`unit_id` 为空，`asset_id`/`version_id`/`frame_key` 为空字符串（用量台账中对应 `asset_id`/`version_id`/`frame_key` 为 `NULL`）。
  - `analysis_index_heads`：每个任务（`semantic_analysis`/`text_embedding`/`visual_embedding`/`ocr`）至多一行，记录活跃目标 `provider_id`/`model`/`model_version`、`generation`（>0，按任务单调递增）、`space_id`、可选 `switch_job_id`、`activated_at` 以及上一代 `prev_provider_id`/`prev_model`/`prev_model_version`/`prev_generation`/`prev_space_id`/`prev_activated_at`。无索引头时沿用 v1 策略解析；存在索引头时只使用其目标提供方身份（核对其模型/版本、启用与能力），提供方缺失/禁用/缺能力/身份不符时明确降级并给出说明，不静默回落旧提供方。向量空间标识 `space_id = sha256(canonical_json({provider_id, model, model_version, task_group, shared_image_text_space}))`，其中 `task_group` 对文本/视觉嵌入分别为 `text`/`visual`、共享图文空间为 `shared_image_text`，语义分析/OCR 为 `semantic`/`ocr`。`shared_image_text_space=true` 仅声明共享空间标识与能力，不实现跨模态向量互相召回复用。修改提供方模型/版本或共享空间标记时，引用该提供方的活跃索引头同步身份与空间、递增代次并写事件/审计。备份校验/恢复纳入 v16 新表与列；恢复清空分析单元/结果/向量但保留索引头、提供方与策略配置，启动后按活跃空间重建。检索只读路径在索引头提供方不可用、查询向量失败、维度不匹配或覆盖不足时继续使用词法与其他可用路径并说明；`index_generation` 在激活/回滚/提供方身份同步时递增。
  - **检索读取的派生层**：词法索引由权威元数据、当前有效语义建议与当前有效 OCR 区域文本共同重建；语义建议（含部分分段聚合结果）或 OCR 结果成功结算后递增 `index_generation` 并写入 outbox 刷新对应 `search_documents`；provider 或分析策略配置变化会标记搜索文档重建，协调器在派生未暂停时重建并递增 `index_generation`。`search_documents.ocr_json` 保存规范排序的可定位 OCR 区域 `{frame_key, track_id?, region, text, confidence?}[]`，新鲜度与漂移核对同语义 JSON。`derived.version_stats` 处理器版本 `2` 在统计 JSON 与 `derived_outputs.manifest_json` 中写入确定性特征对象 `derived`（见 §8.14）；这些估计值只用于排序证据与命中理由，不进入权威事实或硬过滤。
- **工作单元与输入摘要**：
  - `semantic_analysis`：先生成版本确定性目标帧序列（静态图为唯一帧；帧序列沿用默认序列播放帧；无序列时沿用 FrameMap 槽位；按首次出现去重），并计算基础摘要 `semantic_input_digest = sha256(规范 JSON)`，输入为版本内容与结构：`{asset_class, file_refs:[{role,blob_sha256,size_bytes,width,height}], frame_map, sequences, default_sequence}`（对象键按字母序、无多余空白、UTF-8）。
    - 目标帧数 ≤ 64 且原预览布局可容纳时保持单段：1 个资产级单元（`frame_key = ""`），`input_digest = semantic_input_digest`，沿用原 `filmstrip`（序列）/`contact_sheet`（静态图或无序列）预览协议。
    - 否则按预览单边 ≤ 8192、总像素 ≤ 16,777,216、manifest ≤ 64 项分段：第 0 段 `kind = "representative"`，从目标序列等距选取包含首尾的代表帧（最多 16 帧且受 `contact_sheet` 布局约束；若单帧仍超布局则回退首帧并由该单元报 `input_unavailable`）；其余目标帧按目标顺序切分 `kind = "range"` 段，每段 ≤ 64 帧且用带编号 `contact_sheet` 布局可容纳。各段目标索引互不重叠并集覆盖全部目标帧；分段键 `seg:{index:04}`，段数写入 `count`。
    - 分段 `input_digest = sha256(规范 JSON({schema:"semantic-segment-v1", semantic_input_digest, index, count, kind, preview_kind, columns, total_frames, frame_indices, frame_keys}))`；单元与 provider 请求的 `input_digest` 一致。每段是独立工作单元，按实际 provider 调用计费、并发、预算、审计与出域日志；调度要求同资产同版本前序分段已有有效结果或已失败/跳过才派发后续分段（代表帧优先）；重启、预算恢复或 `retry_failed` 只补缺失分段并复用已完成段。分段结果 `frames_seen` 为响应实际看过的帧（省略时为本请求 manifest 全部帧），`coverage_intervals` 按完整目标序列计算。只有全部分段结果有效且实际 `frames_seen` 并集覆盖全部目标帧才计完整语义覆盖；部分分段或部分帧响应计入部分覆盖。
  - `text_embedding`：每个当前版本 1 个单元。`input_digest` 基于实际文本而非仅修订号：规范 JSON `{title,summary,description,category,series,applicable_scenes,avoid_scenes,notes,tags,aliases,semantic_summary,semantic_tags,ocr}`（缺失标量为 `null`、列表为 `[]`；`aliases` 为与当前标签关联的受控词表别名；`semantic_*` 为当前有效（含部分覆盖聚合结果）的语义建议；`ocr` 为当前有效 OCR 区域 `[{frame_key, track_id?, region:{x,y,width,height}, text}]`（时间媒体带 `track_id` 以隔离多轨），按 `(track_id,frame_key,y,x,width,height,text)` 排序）。
  - `visual_embedding`：当前版本每个适用的非空 FrameMap 槽位键 1 个单元（`single` 静态图为其唯一 `f00` 帧）；空槽不产生单元，也不计入适用帧数。`input_digest` 基于 `{renderer:{id:"shiori-frame-preview",version:"1"}, provider_id, model, model_version, source_blob_sha256, frame_key, rect, rotated, trim, source_size, pivot, empty}`；多文件帧另含 `source_file`（非 `primary` 时）与 `source_file_ordinal`（非 0 时）。
  - `ocr`：当前版本每个适用的非空 FrameMap 槽位键 1 个单元（`single` 静态图为其唯一 `f00` 帧）；空槽不产生单元，也不计入适用帧数。`input_digest` 字段与 `visual_embedding` 相同（帧渲染身份、几何、源 Blob 与提供方身份）。结果按帧保存到 `analysis_results`，不写权威元数据。
- **复用与失效**：仅当当前输入摘要以及当前生效配置（索引头或策略解析）的 provider/model/version 与已存结果/向量一致时，结果才视为有效并可复用、计入覆盖率和检索；固定单元按其自身固定目标身份判定。元数据、语义建议或 OCR 结果变化只改变文本摘要，重算文本向量并复用视觉向量；OCR 结果变化不影响视觉向量摘要；内容或版本变化产生新 `version_id`，旧单元/结果只服务旧版本；切换 provider/model/version 或移除 provider 使旧结果保留但不再可复用（覆盖回到待处理）。`metadata_write` 不自动产生权威描述；语义建议单独统计。
- **等待原因（`wait_reason`）**：`derived_paused`、`task_disabled`、`outbound_not_authorized`、`provider_missing`、`provider_disabled`、`outside_schedule`、`waiting_budget`。外部任务需 `enabled + outbound_authorized + 存在具备该任务能力且启用的 provider + 预算/并发/时间窗`；本地任务不要求 `outbound_authorized`，但仍需 `enabled + 存在具备能力且启用的 provider + 预算/并发/时间窗`。索引头或固定单元目标提供方缺失/禁用/缺能力/身份不符时，调度等待原因按既有稳定集合映射为 `provider_missing` / `provider_disabled`（查询说明区分 `provider_changed`/`identity_mismatch`），不做静默回退。默认新库不产生任何外部调用。`derived_paused` 仅由完整派生暂停（`admin.maintenance.pause_derived`）产生；`admin.maintenance.pause_index` 不阻断分析派发，也不产生该等待原因。
- **触发器**：`auto` 单元仅在 import/version 创建或相关输入（元数据变更对文本向量；语义建议成功对文本向量；OCR 结果成功对文本向量与词法索引）变化时，且策略 `enabled`、`trigger=auto`、存在可用 provider，并且外部任务已 `outbound_authorized`（本地任务免外调授权）时入队；启用 auto 不回填既有积压。`manual` 由 `admin.analysis.batch.submit` 提交。`scheduled` 策略仅在配置的本地时间窗内、任务启用且存在可用 provider（外部任务还需 `outbound_authorized`）时扫描符合条件的积压并入队；窗口外不扫描、不入队；窗口结束停止派发新调用、允许在途完成，剩余项保持 `queued` 并以 `wait_reason = "outside_schedule"` 等待下一窗口。**排队单元的时间窗始终按当前策略 `trigger` 判定**：`policy.set` 立即按新策略重算既有 `queued` 单元的时间窗等待原因（切换到 `scheduled` 时立即受新时间窗约束并可在窗口外标记 `outside_schedule`；切换到 `auto`/`manual` 时立即解除时间窗等待并继续按其他前置条件派发；`manual` 批次在 `scheduled` 策略下同样等待窗口）。已有 `failed`/`unknown` 单元仅在其目标身份（input_digest 与 provider/model/version）仍与当前 spec 一致时跳过，不自动循环重试；输入或有效 provider 变化时为当前 spec 入队新单元。同一规范化目标（同一 `queued`/`running` 目标身份，含提供方身份与 `provider_pinned`）至多有一个可派发单元，同一作用域与固定标记/目标身份至多一个 `queued` 单元；固定单元不得被非固定调度重定向或合并到非固定任务，普通批次与切换批次不互相复用覆盖任务；入队/刷新在事务内合并或原地更新既有 `queued` 单元，避免重复调用与重复计费。派发前重新校验生命周期（活跃）、当前版本、输入摘要、授权、provider 配置（endpoint/model/version/enabled/cost/capabilities）、当前策略时间窗、完整 `derived_paused`、预算与并发；不满足时以稳定 `wait_reason` 重新排队且不发起 HTTP。
- **预算与并发**：按库设置时区计算本地日 `YYYY-MM-DD` 统计 `spent_cents`/`reserved_cents` 与预算；并发名额按全局活跃在途预留数（`analysis_usage.status = 'reserved'`，不分本地日）计算，跨本地日或时区变化不重置也不突破 `max_concurrency`。每次 provider 调用前在短事务中预留：`spent_cents + reserved_cents + cost_cents <= daily_budget_cents` 且活跃预留数 `< max_concurrency`；事务外构造输入并调用 HTTP provider（总请求耗时不超过实现中的请求总时限）；完成后短事务结算（成功/失败/无效响应均消耗预算，重试重新预留）并释放名额。预算耗尽时标记 `waiting_budget`，待本地日切换或预算提高后重新派发。派发前复核发现 provider 配置变化、预算/并发不再满足时释放预留（`cancelled`，不计花费）并重新排队；`spawn` 失败或 worker 异常退出同样回退/结算预留与单元，不留下 `running` 或 `reserved` 残留。
- **恢复与晚到结果**：Core 在开始接受任何请求前同步执行分析启动恢复：`running` 单元标记为 `failed` 且 `error.reason = "result_unknown"`，其 `reserved` 台账条目转为 `unknown`（计入已消耗预算），不自动重试；`queued` 单元保留并重新检查窗口/授权/预算；启动恢复同时清理孤立的 `reserved` 台账，且不会误伤恢复完成后新请求创建的 `reserved` 条目。`retry_failed=true` 的批次重新入队当前目标下 `failed`/`unknown` 单元以及因任务取消（`error.reason = "job_cancelled"`）或固定提供方身份变化（`error.reason = "provider_changed"`）而 `skipped` 的单元（同目标原地重新入队；输入摘要或 provider 身份已变化时创建新单元并保留旧失败行）；取消排队中分析任务立即置 cancelled 并跳过排队单元，取消执行中任务协作停止后续派发并允许在途调用结算保留已有结果。调用成功后在结算事务中先按请求输入摘要/provider/model 保存结果或向量（请求输入的 `input_digest` 必须与预留摘要一致，否则不调用 provider 并标记 `skipped`/`input_changed`），再按**当前生效**的 provider/model/version 与当前输入摘要复核资产仍活跃且为当前版本；provider 切换/禁用/移除或摘要不一致时单元标记 `skipped`（`error.reason = "input_changed"`/`"version_changed"`/`"asset_not_active"`），已发起的调用仍计入用量花费，晚到结果只保留在旧键下，不计入当前覆盖率或复用。固定单元晚到结果只按预留目标身份校验并写入其旧空间/预留身份键，不受当前活跃索引头影响；若目标提供方配置已改成不同模型/版本或缺失/禁用，固定单元以 `provider_changed` 失败/跳过，不写入新身份空间，且不影响活跃索引头查询。OCR 结果成功结算同样刷新词法索引并在 `text_embedding` 策略为 auto 且可派发时按新文本摘要入队文本向量。


以下每节给参数、结果、前置条件、幂等与错误；示例中的 UUID 与哈希为示意值。`params {}` 的方法请求省略 `params` 时同样视为 `{}`。

- **时间媒体转写与帧分析（schema v20）**：可配置任务集合为 `semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr`、`transcription`；`transcription` 接受 provider `capabilities`/`local_capabilities`，按音频轨 30 秒以内分块（工作单元 `frame_key = "{track_id}:{start_ms}-{end_ms}"`）抽取单声道 16 kHz PCM WAV 并请求 provider；结果写入 `analysis_results`（`task_kind = "transcription"`）并派生 `transcript_segment` 内容单元，无向量索引头，`admin.analysis.switch.*` 仅接受 `text_embedding`/`visual_embedding`（其他任务返回 `invalid_request`，`reason = "unsupported_task"`）。时间媒体采样帧（`media_frames.sample_roles` 含 `ocr`/`visual`/`storyboard`）参与既有 `ocr`/`visual_embedding` 分析：输入摘要包含版本、轨道/帧身份、像素摘要与 provider 身份，分析单元/结果/向量按 `(track_id, frame_key)` 组合键 `"{track_id}:{frame_key}"` 隔离（多视频轨相同 `frame_key` 不合并、不串图）；OCR 结果派生 `ocr_frame` 内容单元。转写与画面分析复用 `analysis_*` 单元/结果/用量/出域与预算、并发、局部性规则；`media_index` 任务使用 `jobs`/`jobs_items` 与 `media_index_state`/`media_checkpoints`，不写入分析用量台账。

### 8.1 `server.info`

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数：`{}`。
- 结果 `ServerInfo`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `protocol_version` | string | `"1"` |
| `api_version` | string | `"1"` |
| `server_version` | string | Core 构建版本 |
| `library_id` | string | 当前库 UUID |
| `library_schema_version` | u32 | 当前库 schema 版本（当前契约为 23） |
| `started_at` | string | Core 启动时间 |
| `pid` | u32? | Core 进程 PID（兼容扩展，可省略） |
| `event_seq` | u64? | 当前已分配的最新事件序号（兼容扩展，可省略） |
| `index_generation` | u64 | 当前派生索引代次；权威变更/索引重放后递增 |
| `derived_paused` | bool | 完整派生处理暂停开关（`admin.maintenance.pause_derived`）；索引单独暂停见 `admin.maintenance.pause_index` |
| `supported_asset_classes` | string[] | 当前实际支持类别：`["static_image", "frame_sequence", "document", "timed_media", "model", "bundle", "opaque"]`（阶段 5.3 起 `model` 为 `supported`） |
| `supported_preview_kinds` | string[] | `["frame", "contact_sheet", "filmstrip", "slot_overlay"]` |
| `max_request_bytes` | u64 | 4194304 |
| `max_response_bytes` | u64 | 67108864 |

- 成功示例：

```json
{"protocol_version":"1","id":"r1","ok":true,"result":{"protocol_version":"1","api_version":"1","server_version":"0.1.0","library_id":"018f4c2a-0000-7000-8000-0000000000ff","library_schema_version":23,"started_at":"2026-12-17T10:00:00Z","index_generation":7,"derived_paused":false,"supported_asset_classes":["static_image","frame_sequence","document","timed_media","model","bundle","opaque"],"supported_preview_kinds":["frame","contact_sheet","filmstrip","slot_overlay"],"max_request_bytes":4194304,"max_response_bytes":67108864}}
```

- 失败示例（缺少 token）：

```json
{"protocol_version":"1","id":"r1","ok":false,"error":{"code":"unauthenticated","message":"missing token","retryable":false,"details":{"reason":"missing_token"}}}
```

### 8.2 `session.info`

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数：`{}`。
- 结果 `SessionWhoAmIResult`：`is_admin: bool`、`principal: PrincipalRef`、`effective_tier: CapabilityTier | null`、`session: SessionInfo | null`。admin 通道 `is_admin = true`、`effective_tier = null`、`session = null`；data 通道返回当前会话（含 `tier`、`status`、`expires_at`、`never_expires?`、`quota`）。
- 失败：`unauthenticated`（会话过期/撤销）。MCP 适配器在 `initialize`/`tools/list` 时用该结果确定可见工具并验证会话。

```json
{"protocol_version":"1","id":"r2","ok":true,"result":{"is_admin":false,"principal":{"kind":"ai","id":"agent-claude","display_name":"Claude Code"},"effective_tier":"read_only","session":{"session_id":"018f4c2a-0000-7000-8000-0000000000aa","principal":{"kind":"ai","id":"agent-claude","display_name":"Claude Code"},"adapter":"mcp","tier":"read_only","scope":{"library_id":"018f4c2a-0000-7000-8000-0000000000ff"},"status":"active","created_at":"2026-12-17T10:00:00Z","expires_at":"2026-12-18T10:00:00Z","quota":{}}}}
```

### 8.3 `admin.server.info` 与 `admin.shutdown`

- 通道：admin；仅管理员。
- `admin.server.info` 参数 `{}`，结果 `AdminServerInfo`：`server: ServerInfo`、`runtime_dir: string`、`library_path: string`，以及可选兼容字段：`tenant_id?`（库当前租户归属；未设置时省略）、`data_listen?`/`admin_listen?`（实际 TCP 监听 `ip:port`；未启用时省略）。这些字段仅经 admin 通道返回，不加入普通 `ServerInfo`，也不泄露令牌。旧版客户端可忽略未知可选字段。
- `admin.shutdown` 参数 `{}`，结果 `ShutdownResult { shutting_down: true }`。Core 停止接受新请求，等待在途写事务完成，关闭连接并退出；不影响已提交状态。调用后连接可能立即关闭。

```json
{"protocol_version":"1","id":"r3","ok":true,"result":{"server":{"protocol_version":"1","api_version":"1","server_version":"0.1.0","library_id":"018f4c2a-0000-7000-8000-0000000000ff","library_schema_version":22,"started_at":"2026-12-17T10:00:00Z","index_generation":0,"derived_paused":false,"supported_asset_classes":["static_image","frame_sequence","document","timed_media","bundle","opaque"],"supported_preview_kinds":["frame","contact_sheet","filmstrip","slot_overlay"],"max_request_bytes":4194304,"max_response_bytes":67108864},"runtime_dir":"/run/user/1000/shiori/018f4c2a-0000-7000-8000-0000000000ff","library_path":"/home/user/Shiori/library"}}
```

```json
{"protocol_version":"1","id":"r4","ok":true,"result":{"shutting_down":true}}
```

失败（data 通道调用）：

```json
{"protocol_version":"1","id":"r4","ok":false,"error":{"code":"capability_required","message":"admin methods require the admin channel","retryable":false,"details":{"required_channel":"admin","method":"admin.shutdown"}}}
```

### 8.4 会话管理

#### `session.open`

- 通道：仅本地 data 通道（Unix socket/named pipe），无需 `token`（提供 `token` 返回 `invalid_request`，`details.field = "token"`、`details.reason = "token_not_allowed"`；admin 通道返回 `invalid_request` / `data_channel_only`；TCP data 通道返回 `invalid_request` / `tcp_bootstrap_disabled`，所有 TCP data 调用必须使用 admin 通道签发的会话 token）；不支持 `idempotency_key`（`invalid_request` / `idempotency_key_not_supported`）。
- 作用：任意主体/适配器自助打开一个新的只读会话，无需人工签发。固定档位 `read_only`、范围当前库、配额不限制、有效期无限制（`never_expires = true`）。
- 参数 `OpenSessionParams`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `principal` | `{kind:"ai"|"human", id, display_name?}` | 必填；主体类型与 ID 非空 |
| `adapter` | string | 必填；任意非空适配器标识（如 `mcp` / `cli` / `ui`） |
| `client_name` | string? | 可选客户端名 |

- 结果 `IssueSessionResult`（`session: SessionInfo`、`token: string`，`token` 仅此次返回）。每次调用创建新会话；审计 `session.open` 记录主体、会话、适配器与 `tier = read_only`，并写事件 `session.changed`。错误：`invalid_request`（参数/主体/适配器非法，或携带 `token`/`idempotency_key`）。
- 返回示例（节选）：

```json
{"protocol_version":"1","id":"r4s","ok":true,"result":{"session":{"session_id":"018f4c2a-0000-7000-8000-0000000000ab","principal":{"kind":"ai","id":"mcp-client"},"adapter":"mcp","tier":"read_only","scope":{"library_id":"018f4c2a-0000-7000-8000-0000000000ff"},"status":"active","created_at":"2026-12-21T10:00:00Z","expires_at":"9999-12-31T23:59:59Z","never_expires":true,"quota":{}},"token":"shiori_018f4c2a-0000-7000-8000-0000000000ab_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}}
```

#### `admin.session.issue`

- 通道：admin；不支持 `idempotency_key`（提供即 `invalid_request` / `idempotency_key_not_supported`）。
- 参数 `IssueSessionParams`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `principal` | `{kind:"ai"|"human", id, display_name?}` | 必填；绑定的主体 |
| `adapter` | string | 必填；`mcp` / `cli` / `ui` / 其他适配器标识 |
| `client_name` | string? | 可选客户端名 |
| `tier` | `CapabilityTier`? | 默认 `read_only`；也可直接签发更高档位（由人类管理员决定） |
| `scope` | `{library_id}`? | 默认当前库；不同库返回 `out_of_scope`；只接受 `library_id` 字段（未知字段返回 `invalid_request`/`unknown_field`） |
| `ttl_seconds` | u64? | 默认 86400；`0` 表示无限制（`never_expires = true`）；否则范围 60–2592000 |
| `quota` | `SessionQuota`? | 可选配额：`max_requests_per_minute`、`max_requests_per_day`、`max_batch_size`、`max_content_bytes` |

- 结果 `IssueSessionResult`：`session: SessionInfo`、`token: string`。`token` 仅此次返回。`SessionInfo` 的 `never_expires` 可选布尔，仅在无限制会话时输出 `true`；此时 `expires_at` 为 `"9999-12-31T23:59:59Z"`。`SessionScope` 为 `{library_id}`。
- 错误：`invalid_request`（参数/ttl/scope）、`out_of_scope`（scope 非当前库）、`conflict`（主体配置冲突等）。

成功示例：

```json
{"protocol_version":"1","id":"r5","ok":true,"result":{"session":{"session_id":"018f4c2a-0000-7000-8000-0000000000aa","principal":{"kind":"ai","id":"agent-claude","display_name":"Claude Code"},"adapter":"mcp","client_name":"claude-code","tier":"read_only","scope":{"library_id":"018f4c2a-0000-7000-8000-0000000000ff"},"status":"active","created_at":"2026-12-17T10:00:00Z","expires_at":"2026-12-18T10:00:00Z","quota":{"max_requests_per_minute":120}},"token":"shiori_018f4c2a-0000-7000-8000-0000000000aa_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}}
```

失败示例（ttl 越界）：

```json
{"protocol_version":"1","id":"r6","ok":false,"error":{"code":"invalid_request","message":"ttl_seconds must be 0 (unlimited) or between 60 and 2592000","retryable":false,"details":{"field":"ttl_seconds","reason":"out_of_range","min":60,"max":2592000}}}
```

#### `admin.session.list`

- 参数 `SessionListParams { include_revoked?: bool }`（默认 `true`）。结果 `SessionListResult { sessions: SessionInfo[] }`，包含状态、过期与撤销时间、`never_expires?`、`last_used_at?`（最近一次 data 通道成功鉴权时间，见 §3）、`scope.library_id`；按创建时间倒序。`include_revoked: false` 时排除已撤销会话（过期但仍可刷新者保留）。

```json
{"protocol_version":"1","id":"r7","ok":true,"result":{"sessions":[]}}
```

失败示例（非 admin 通道）：

```json
{"protocol_version":"1","id":"r7b","ok":false,"error":{"code":"capability_required","message":"admin methods require the admin channel","retryable":false,"details":{"required_channel":"admin","method":"admin.session.list"}}}
```

#### `admin.session.refresh`

- 参数 `RefreshSessionParams { session_id, ttl_seconds? }`（默认 86400；`0` 表示设为无限制；否则范围 60–2592000）。结果 `SessionResult { session }`。新过期时间设为 `max(请求到期时间, 当前到期时间)`（请求为无限制时取无限制）：相同或更短 TTL 不会缩短现有有效期（不会只增加 1 秒），更长 TTL 才延长；无限制会话不会因后续有限续期缩短；过期会话可刷新恢复为 `active`；**不轮换 token**；已撤销会话返回 `conflict`（`details.reason = "session_revoked"`）；未知会话 `not_found`。支持幂等键。

成功示例（节选 `session` 字段；完整 `SessionInfo` 见 8.4 签发示例）：

```json
{"protocol_version":"1","id":"r7c","ok":true,"result":{"session":{"session_id":"018f4c2a-0000-7000-8000-0000000000aa","principal":{"kind":"ai","id":"agent-claude"},"adapter":"mcp","tier":"read_only","scope":{"library_id":"018f4c2a-0000-7000-8000-0000000000ff"},"status":"active","created_at":"2026-12-17T10:00:00Z","expires_at":"2026-12-19T10:00:00Z","quota":{}}}}
```

失败示例（已撤销会话）：

```json
{"protocol_version":"1","id":"r7d","ok":false,"error":{"code":"conflict","message":"session is revoked","retryable":false,"details":{"reason":"session_revoked"}}}
```

#### `admin.session.set_tier`

- 参数 `SetTierParams { session_id, tier }`。结果 `SessionResult { session }`。立即生效；已撤销会话 `conflict`（`reason = "session_revoked"`）；未知 `not_found`。支持幂等键。

成功示例：

```json
{"protocol_version":"1","id":"r7e","ok":true,"result":{"session":{"session_id":"018f4c2a-0000-7000-8000-0000000000aa","principal":{"kind":"ai","id":"agent-claude"},"adapter":"mcp","tier":"metadata_write","scope":{"library_id":"018f4c2a-0000-7000-8000-0000000000ff"},"status":"active","created_at":"2026-12-17T10:00:00Z","expires_at":"2026-12-18T10:00:00Z","quota":{}}}}
```

失败示例（未知会话）：

```json
{"protocol_version":"1","id":"r7f","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

#### `admin.session.revoke`

- 参数 `RevokeSessionParams { session_id }`。结果 `RevokeSessionResult { session_id, revoked_at }`。首次撤销记录时间；重复撤销幂等返回原 `revoked_at`；未知 `not_found`。支持幂等键。

```json
{"protocol_version":"1","id":"r8","ok":true,"result":{"session_id":"018f4c2a-0000-7000-8000-0000000000aa","revoked_at":"2026-12-17T10:05:00Z"}}
```

失败示例（不存在）：

```json
{"protocol_version":"1","id":"r9","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

### 8.5 导入根

- `admin.import_root.add`：参数 `AddImportRootParams { path, label? }`，结果 `AddImportRootResult { root: ImportRootInfo }`（`root_id`、`path`、`label?`、`added_at`）。`path` 必须为绝对路径、存在且是目录、可读；规范化后的根路径与规范化后的库目录、运行时目录之间不得存在任何包含关系（既不能位于库/运行时内，也不能是其祖先或相等，包括 `/`），否则返回 `invalid_request`（`details.field = "path"`、`details.reason = "path_not_allowed"`）；源文件解析后的规范化路径同样禁止落在库或运行时目录内（纵深防御，逐项 `out_of_scope` / `source_outside_root`）。重复路径返回 `conflict`（`details.reason = "import_root_exists"`）。幂等记录检查先于文件系统校验：同键同参重放即使目录随后被删除仍返回原结果，同键异参返回 `conflict`。Core 保存规范化后的绝对路径。支持幂等键。
- `admin.import_root.list`：参数 `{}`，结果 `ListImportRootsResult { roots: ImportRootInfo[] }`（按 `added_at` 升序）。
- `admin.import_root.remove`：参数 `RemoveImportRootParams { root_id }`，结果 `RemoveImportRootResult { root_id, removed: true }`；未知 `not_found`。移除根不删除已入库资产；未提交草稿此后提交将逐项失败。支持幂等键。

`admin.import_root.add` 成功示例：

```json
{"protocol_version":"1","id":"r10","ok":true,"result":{"root":{"root_id":"018f4c2a-0000-7000-8000-0000000000aa","path":"/home/user/samples","label":"samples","added_at":"2026-12-17T10:00:00Z"}}}
```

`admin.import_root.list` 成功示例：

```json
{"protocol_version":"1","id":"r10b","ok":true,"result":{"roots":[{"root_id":"018f4c2a-0000-7000-8000-0000000000aa","path":"/home/user/samples","label":"samples","added_at":"2026-12-17T10:00:00Z"}]}}
```

`admin.import_root.remove` 成功/失败示例：

```json
{"protocol_version":"1","id":"r10c","ok":true,"result":{"root_id":"018f4c2a-0000-7000-8000-0000000000aa","removed":true}}
```

```json
{"protocol_version":"1","id":"r10d","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

失败示例（相对路径）：

```json
{"protocol_version":"1","id":"r11","ok":false,"error":{"code":"invalid_request","message":"import root must be an absolute existing directory","retryable":false,"details":{"field":"path","reason":"not_absolute_or_missing"}}}
```

### 8.6 维护

- `admin.maintenance.gc`：参数 `GcParams { min_age_seconds? }`（默认 0）。结果 `GcResult { removed_blobs, removed_bytes, removed_tmp_files, removed_blob_hashes, removed_export_staging? }`（`removed_export_staging` 为本次清理的导出暂存目录数，值为 0 时省略）。按 7.2 的 GC 条件清理孤立 Blob 和过期 `tmp/` 条目，并清理 `derived/` 下无对应 `derived_outputs` 行且超过 `min_age_seconds` 的预览/媒体帧/波形/试听缓存文件（不触碰源文件包/Blob）；缩略图缓存（`preview_thumbnail` 行）与其他派生缓存一样以 `relative_path` 参与 GC 引用判断；不删除有引用或受保护（在途暂存、备份快照、活动导出）的 Blob，删除成功的 Blob 同步删除 `blobs` 元数据行（删除前重新确认无有效引用）；过期 `open` 草稿及其预览文件也会被清理，`committed` 草稿在关联任务未终态时保留、终态后连同草稿预览记录/文件一并清理。同时按交付记录清理终态交付在目标父目录留下的 `.shiori-export-<delivery_id>.tmp` 暂存目录与库内终态导出任务目录；仍处于 `queued`/`running` 的交付暂存受保护，未知交付的残留暂存不再扫描。`removed_blob_hashes` 列出本次删除的 SHA-256（按字典序）。支持幂等键（同键重放返回原结果）。
- 后台保留策略任务自动执行与上述相同的过期回收站 purged 流程和物理 GC（默认 `min_age_seconds = 0`，带合理节流），并在到期资产权威状态、审计、outbox 与事件提交后才删除 Blob/临时文件；过期 `open` 草稿及预览、关联任务已终态的 `committed` 草稿及预览、过期/取消/关联导入作业已终态的受控上传会话及其暂存目录、终态导出暂存目录由同一维护周期清理（不受鉴权上下文影响）。备份快照保护期间不物理删除快照引用 Blob；`admin.maintenance.gc` 也触发同一清理。索引重建见 §8.43。
- `admin.maintenance.pause_derived` / `resume_derived`：参数 `{}`，结果 `DerivedMaintenanceResult { derived_paused: bool }`。设置持久化开关 `derived_paused`，幂等；暂停后 outbox 消费者、预览后台生成、索引更新/重建和分析派发停止，权威命令/查询继续；`server.info.derived_paused` 与 `search` 的 `processing.derived_paused` 反映状态。支持幂等键。
- `admin.maintenance.pause_index` / `resume_index`：参数 `{}`，结果 `IndexMaintenanceResult { index_paused: bool }`。设置持久化开关 `index_paused`（以 `settings` 键保存，缺省 false，无需 schema 迁移），幂等。暂停 outbox 消费、索引更新/搜索文档重建和预览派生生成（含按需缓存），但**不暂停**分析调度与 `query_embedding` 读时向量调用：文本/视觉向量仍可按策略派发并完成，权威命令和检索继续使用权威字段与当前有效向量。恢复后 worker 重放积压 outbox 并重建 `search_documents`。`pause_derived` 仍包含全部派生消费暂停；两个开关任一为 true 时 outbox/索引/预览派生消费均暂停，`search` 的 `processing.derived_paused` 反映该合并状态，`server.info.derived_paused` 仍只反映完整暂停开关。支持幂等键。

```json
{"protocol_version":"1","id":"r12","ok":true,"result":{"removed_blobs":1,"removed_bytes":4096,"removed_tmp_files":0,"removed_blob_hashes":["e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"]}}
```

```json
{"protocol_version":"1","id":"r13","ok":true,"result":{"derived_paused":true}}
```

```json
{"protocol_version":"1","id":"r13b","ok":true,"result":{"index_paused":true}}
```

失败示例（非管理员通道）：

```json
{"protocol_version":"1","id":"r14","ok":false,"error":{"code":"capability_required","message":"admin methods require the admin channel","retryable":false,"details":{"required_channel":"admin","method":"admin.maintenance.gc"}}}
```

### 8.7 `events.read`

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数 `EventsReadParams { after_seq?: u64, limit?: u32 }`：`after_seq` 默认 0；`limit` 默认 100，范围 1–500，超范围 `invalid_request`。
- 结果 `EventsReadResult`：`events: Event[]`、`next_seq: u64`、`latest_seq: u64`、`oldest_available_seq: u64`、`has_more: bool`、`gap: bool`、`stream_epoch: u64`（兼容扩展字段，默认 0）。`Event = { seq, event_type, at, data }`。
- 游标与缺口语义：
  - 事件 `seq` 从 1 单调递增，跨重启延续；事件日志保留至少最近 10,000 条且至少 7 天（满足任一上限前不裁剪）。
  - 无事件历史时 `latest_seq = 0`、`oldest_available_seq = 0`、`gap = false`、`events = []`、`next_seq = after_seq`。
  - 若 `after_seq + 1 < oldest_available_seq`（或事件已全部裁掉而 `after_seq < latest_seq`），`gap = true`：Core 从 `oldest_available_seq` 开始最多返回 `limit` 条；调用方必须重新查询相关读模型。否则返回 `seq > after_seq` 的事件。
  - `next_seq` 为最后返回事件的 `seq`，没有返回事件时等于 `after_seq`；`has_more` 表示在 `next_seq` 之后仍有可读事件。`gap = true` 时调用方仍应从返回事件继续或重查。
  - MVP 事件类型：`asset.created`、`asset.version_created`、`asset.metadata_updated`、`asset.trashed`、`asset.restored`、`asset.purged`、`job.updated`、`session.changed`。`data` 不含 token/密钥；`job.updated` 仅含 `job_id`、`status`、`progress`，`session.changed` 仅含 `session_id`、`status`、`tier`。阶段 3.1 增加 `asset.moved`（`asset_id`、`previous_placement`、`placement`）；`asset.version_created` 的 `origin` 可为 `import`/`replace_content`/`structure_update`/`restore`，恢复历史版本时另含 `restored_from_version_id`。阶段 2 增加 `asset.metadata_reverted`（`asset_id`、`metadata_revision`、`previous_revision`、`to_revision?`、`changed_fields`、`reason?`）、`asset.metadata_reviewed`（`asset_id`、`fields`）、`collection.created`（`collection_id`、`name`、`revision`）、`collection.updated`（`collection_id`、`name`、`description?`、`revision`）与 `collection.deleted`（`collection_id`）。
  - 阶段 3.2 增加：`export.delivered`（`delivery_id`、`job_id`、`target_path`、`manifest_sha256`、`manifest_size_bytes`、`item_count`、`output_count`、`total_bytes`）、`export.failed`（`delivery_id`、`job_id`、`target_path`、`reason`）、`approval.requested`（`approval_id`、`action`、`expires_at`）、`approval.decided`（`approval_id`、`action`、`decision`、`status`、`decided_at`）、`approval.executed`（`approval_id`、`action`、`executed_at`）、`approval.revoked`（`approval_id`、`action`、`revoked_at`）、`approval.expired`（`approval_id`、`action`）与 `library.restored`（写入恢复后的库：`library_id`、`backup_id`、`snapshot_sha256`）。另存为新资产创建初始版本时事件 `asset.created` 的 `data` 追加可选 `asset_class`、`source_asset_id`、`source_version_id`；不额外发 `asset.version_created`。
- 权限与范围过滤先于返回；MVP 单库范围返回全库事件（不含敏感字段）。

```json
{"protocol_version":"1","id":"r15","ok":true,"result":{"events":[{"seq":12,"event_type":"asset.created","at":"2026-12-17T10:00:00Z","data":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002"}}],"next_seq":12,"latest_seq":12,"oldest_available_seq":1,"has_more":false,"gap":false,"stream_epoch":0}}
```

失败示例（游标缺口/超限）：

```json
{"protocol_version":"1","id":"r16","ok":false,"error":{"code":"invalid_request","message":"limit must be between 1 and 500","retryable":false,"details":{"field":"limit","reason":"out_of_range","max":500}}}
```

#### `events.watch`（长轮询）

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数 `EventsWatchParams { after_seq?: u64, limit?: u32, timeout_ms?: u64 }`：`after_seq` 默认 0 且为独占游标，`limit` 默认 100 范围 1–500，`timeout_ms` 默认 5000 范围 0–30000（`0` 立即返回）；未知字段或类型/范围错误返回 `invalid_request`（`details.field`/`reason`，`reason = "out_of_range"` 时附 `min`/`max`）。
- 结果 `EventsWatchResult`：复用 `EventsReadResult` 全部字段（含 `stream_epoch`）并增加 `timed_out: bool`。若 `after_seq` 之后存在调用方可见事件，立即返回 `timed_out = false` 的页；否则等待直到出现可见事件、达到 `timeout_ms`、服务关闭、调用方断开、访问代次变化或会话撤销/过期。其中服务关闭、调用方断开与访问代次变化返回空页 `timed_out = true`；会话撤销/过期返回 `unauthenticated` 错误（见下）。等待期间不持有数据库锁，不发送服务端主动推送帧；事件插入与关闭通过进程内信号唤醒等待者，关闭、断开与访问代次通过短间隔复核。
- 游标语义与 `events.read` 相同：隐藏行（不可见资产/字段/集合/交付/任务、`access.*` 对 data）不返回但推进 `next_seq`，重复连接不重复返回；`has_more` 仅在满页后仍发现下一可见事件时为 true；日志裁剪后 `gap = true` 并从 `oldest_available_seq` 开始；无新事件超时时 `next_seq` 指向已扫描末尾/latest，`latest_seq`/`oldest_available_seq`/`gap`/`stream_epoch` 返回当前值。
- 会话撤销/过期在等待中被发现时返回 `unauthenticated`（`details.reason = "session_revoked"`/`"session_expired"`）；服务关闭、客户端连接断开或访问代次变化时返回 `timed_out = true` 空页，调用方重读范围/视图。`stream_epoch` 在备份恢复时递增（见 §8.42），客户端发现变化即重读视图。
- 协作关键事件在 `data` 中携带 `actor: {principal_kind, principal_id, session_id, adapter}`（admin 会话 `session_id = null`、`adapter = "admin"`；系统任务使用 `principal_kind = "system"`），不包含令牌或秘密；元数据事件保留 `changed_fields`、`metadata_revision`、`previous_revision` 与 `decisions`。事件可见性过滤按当前 ACL 裁剪隐藏资产/字段值与元数据合并事件（`asset.metadata_merged`）的 `decisions`（含 `relations` 目标）；帧结构合并事件（`asset.frame_structure_merged`）的 `decisions` 是结构决定记录而非元数据字段，不按元数据字段规则过滤。

### 8.8 `assets.import.plan`

- 通道：data（需 `full_content_write`）或 admin；不写权威资产/版本/Blob 引用，仅读取受控导入根、校验并创建草稿（草稿不是权威资产）。
- 参数 `ImportPlanParams { root_id?, upload_id?, manifest, preview_options? }`。`root_id` 与 `upload_id` 必须且只能提供一个，否则请求级 `invalid_request`（`reason = "missing_field"` 或 `unknown_field`/`conflicting_source`）。`preview_options?: {background?: PreviewBackground, columns?: u32, render_previews?: boolean}` 控制草稿预览底色（默认 `checkerboard`）与格子列数（1–16，越界 `invalid_request`），各预览按对应底色/列数生成并写入清单与缓存键；`render_previews` 默认 `true`，为 `false` 时仍完成条目校验与草稿创建，但跳过草稿预览渲染（`draft_previews = []`），供逐条目预演之外的校验/正式批次草稿使用。`manifest: ImportManifest { items: ImportManifestItem[] }`（1–100 项）。每项 schema 见第 9 节：`source` 必填；`files?` 为附加 FileRef 列表（`role` 不得为 `primary`；除 `primary` 外角色可重复，按该角色在 `files[]` 中的请求出现顺序分配 0 起始 `ordinal`；`file_refs` 顺序为主文件在前，其余按 `files[]` 请求顺序，唯一性按 `(role, ordinal)`）；`metadata?` 默认空；`placement?` 可选（默认 `/`；见下）；`frame_structure?` 默认 `{"mode":"single"}`。
- 前置条件：`root_id` 存在且为已授权导入根，否则请求级 `not_found`。使用 `upload_id` 时上传会话必须存在、状态为 `sealed` 且未过期：`open` → `conflict`（`reason = "upload_not_sealed"`），`consumed` → `conflict`（`reason = "upload_consumed"`），`cancelled`/已清理/不存在 → `not_found`；data 通道调用者必须与上传会话绑定的 `session_id` 相同，未绑定数据会话的 admin 所有上传会话或绑定其他会话的上传会话对 data 通道均返回 `not_found`；admin 通道可使用任意上传会话（绑定任意数据会话或 admin 所有）。来源相对目录为上传暂存目录，路径规则与根内 `source` 相同（越界 `out_of_scope`/`source_outside_root`），文件内容以封存哈希为准；封存后上传文件只读。
- `placement`：每个条目可省略（根导入默认 `{"path":"/"}`，上传导入默认上传会话的 `target_placement`）。请求的 `placement.path` 必须符合 §7.1；非法为逐项 `invalid_request`（`field = "placement.path"`，`reason = "invalid_placement_path"`）。上传导入时指定路径必须等于目标位置或位于其下（`target = "/"` 时任意合法路径）；否则逐项 `out_of_scope`（`reason = "placement_outside_target"`）。根导入时非根路径也必须在活跃资产间唯一；与既有活跃资产冲突为逐项 `conflict`（`reason = "placement_conflict"`，`details.current_asset_id`，`details.placement`）。`ImportDraftItem` 增加 `placement` 字段记录规范化路径。
- 逐项计算与校验：
  - **格式探测与并行管线（阶段 5.1，2026-12-31 扩展）**：主文件按扩展名与魔数探测格式。静态图主文件（`image/png`、`image/jpeg`、`image/vnd.adobe.photoshop`，解码 `png`/`jpeg`/`psd` 描述符）继续走静态图路径（读取上限 64 MiB、单边 ≤ 8192、总像素 ≤ 67,108,864；对 `source` 与每个 `files[].source` 分别按实际 MIME 解码校验；PSD 仅解码合成图像、不暴露图层；解码失败/超限为逐项 `invalid_request`；静态图包内的非静态图附加文件沿用逐项 `unsupported_type`）。非静态图主文件按注册格式解析：图集/引擎/文档/表格/字幕/HTML/SVG/PDF/ZIP/时间媒体/模型走内容管线并写入 `content_profiles`/`content_units`（属于派生，随权威文件包绑定版本）；新增 `tpsheet`（TexturePacker Godot `.tpsheet`，`FrameSequence`，支持 `region`/`margin` 与 `animations` 序列）与 `pmx`（仅模型包识别与头部报告）；未知格式保存为 `opaque`，profile `parse_state = unsupported` 且返回能力信息，不丢源文件；非图像文件技术事实使用真实 MIME/大小/哈希与中性零几何。非静态图条目提供的 `frame_structure` 仅允许省略或 `{"mode":"none"}`，否则逐项 `invalid_request`（`field = "frame_structure"`，`reason = "frame_structure_not_applicable"`）；图集/引擎帧结构由描述文件派生；单包文件数上限 256。依赖缺失为逐项 `invalid_request`（`reason = "missing_dependency"`，`details.dependency`/`dependency_kind`）；已知格式损坏/不支持版本为逐项 `invalid_request`/`unsupported_type`（`reason` 如 `invalid_atlas`/`unsupported_format_version`/`encrypted_pdf`/`zip_path_traversal`/`zip_unsafe_entry`/`encrypted_zip`/`nested_archive`/`invalid_zip`）；超预算为逐项 `invalid_request`（`reason = "content_limit_exceeded"`，`details.limit`/`limit_value`）。外部工具缺失不使条目失败：PDF/ZIP 文件仍入库并返回 `parse_state = tool_missing` 与警告，文件可读可导出。单包失败不影响同批其他包。
  - 对 `primary` 与每个附加文件分别计算 `sha256`、`size_bytes`、`source_width`、`source_height`、`has_alpha_channel`、`total_pixel_count`、`transparent_pixel_count`、`is_fully_opaque`（定义见 7.1）。版本级 `technical_facts` 取 `primary` 值；每个 `FileRefView.technical_facts` 给出该文件事实。读取并解码在事务外完成。
  - 帧结构校验见第 9 节：`single` 生成 1 个槽位 `f00`、`slot_count = 1`、无序列、`asset_class = static_image`；`grid` 生成 `columns * rows` 个槽位、`explicit` 与 `files` 按显式帧列表生成槽位，均为 `asset_class = frame_sequence`。`grid` 需要 `grid` 对象与至少一个 `sequences`；`explicit` / `files` 需要非空 `frames` 与至少一个 `sequences`。
  - 网格越界返回逐项 `invalid_request`，`details` 含 `reason = "grid_out_of_bounds"`、`slot_index`、`frame_key`、`column`、`row`、`rect`、`source_width`、`source_height`，指出按帧序首个越界槽位。未覆盖的右侧/底部剩余边距记录警告 `grid_margin_unused`，不转换为帧。
  - 显式/多文件帧校验（细节见 §9.1）：`rect` 必须落在其 `source_file`/`source_file_ordinal`（默认 0）指向的文件边界内；显式模式必须提供 `rect`，`files` 模式省略 `rect` 时取该文件整图矩形；键必须非空且唯一；`(source_file, source_file_ordinal)` 必须存在于版本的 `primary`（ordinal 0）或 `files` 中；`trim`、`source_size`、`pivot` 按 §9.1 校验；帧级校验错误 details 含 `source_file_ordinal`。失败返回逐项 `invalid_request` 及对应 `reason`/`details`。
  - `empty_keys` 仅用于 `grid`，其中的键必须存在且不重复，否则逐项 `invalid_request`（`unknown_frame_key` / `duplicate_empty_key`）。`explicit`/`files` 通过帧对象的 `empty` 字段标记空槽。空槽不参与播放除非序列显式列出。
  - 序列：名称非空且唯一；`frames` 非空且全部引用现有帧键；每个序列必须且只能提供 `fps`（正有限数且 ≤ 1000）或 `frame_durations_ms`（与 `frames` 等长、每项 > 0）；`loop` 必填；`pivot` 可选。违反时逐项 `invalid_request`，`details.reason` 分别为 `timing_required`、`timing_conflict`、`invalid_fps`、`frame_durations_length_mismatch`、`invalid_frame_duration`。序列引用空帧允许，产生警告 `sequence_includes_empty_frame`；空槽未被任何序列引用产生警告 `empty_slot_not_in_sequence`。
  - 生成草稿预览清单 `draft_previews`（`render_previews = false` 时跳过本步并返回空清单）：`grid`/`explicit`/`files` 产出 `slot_overlay`（全部槽位）与 `filmstrip`（默认序列）；`single` 产出 `frame`（`f00`）。非帧资产不产出草稿帧预览（`draft_previews = []`）；图集/引擎帧包按派生帧结构生成草稿预览。底色默认 `checkerboard`；草稿预览的 `preview_id` 以 `dpv_` 开头，`asset_id = "draft:<draft_id>:<item_index>"`、`version_id = "draft"`。单个草稿预览超出 §8.16 画布预算时：`slot_overlay`/`contact_sheet` 会尝试 1–16 列中可容纳的列数；仍不可容纳或 `filmstrip` 超限时跳过该预览并在条目 `warnings` 追加 `draft_preview_skipped`（`details` 含 `kind` 与限额），不使条目预演失败、不阻塞导入；条目仍成功且保留其余可生成预览。
- 结果 `ImportPlanResult`：

| 字段 | 说明 |
|---|---|
| `draft_id` | 新建草稿 UUID；保留 1 小时（3600 秒），过期后 `not_found`（`details.reason = "draft_expired"`）。未提交的 `open` 草稿及其预览在过期后由维护周期清理；提交后的 `committed` 草稿在其关联任务未终态时保留以支持恢复，任务到达终态后由维护周期连同残留草稿预览记录/文件清理 |
| `expires_at` | 草稿过期时间 |
| `items` | `ImportPlanItemResult[]`：`index`（原始 manifest 下标）、`source`、`ok`、`error?`、`warnings[]`、`draft?` |
| `success_count` / `failure_count` / `status` | 汇总；`status`：全部成功 `succeeded`、部分 `partial`、全部失败 `failed` |

`ImportPlanItemResult.draft`（`ok = true` 时存在）：`asset_class`、`source_sha256`、`size_bytes`、`technical_facts`、`file_refs`（实现始终序列化且至少包含 `primary`；按 `primary` 在前、`files[]` 请求顺序给出每个 FileRef 的 `role`、`ordinal`（0 时省略，缺失按 0）、`name`、`mime`、`blob_sha256`、`size_bytes`、`relative_path?`（非 PNG 包给出规范化包内路径）与每文件 `technical_facts`）、`frame_map`、`sequences`、`frame_structure_summary`、`metadata`、`draft_previews`。

- 草稿记录成功项以及逐项预检失败（原始 `index`、`source` 与完整 `ApiError`）；若没有任何成功项（全部失败），`draft_id` 仍返回但可提交项为空，提交时返回 `invalid_request`（`reason = "draft_empty"`）。预检失败项在正式导入时按原索引继续出现在任务结果中，不重新解码源文件。同一请求重复调用（同键同参）返回原结果；草案访问限于创建它的管理员/会话。
- 错误汇总：请求级 `not_found`（根）、`capability_required`、`invalid_request`（manifest 结构、批大小、未知字段）；逐项错误在该项 `error`。

成功示例（D 单图条目，含草稿预览清单）：

```json
{"protocol_version":"1","id":"r17","ok":true,"result":{"draft_id":"018f4c2a-0000-7000-8000-0000000000cc","expires_at":"2026-12-17T11:00:00Z","items":[{"index":0,"source":"d/upward_burst.png","ok":true,"warnings":[],"draft":{"asset_class":"static_image","source_sha256":"319b53160e0bd5ce163eb8c4497b70d952ff9aca619687a7e0c950b696d7bc8d","size_bytes":8249,"technical_facts":{"mime":"image/png","size_bytes":8249,"sha256":"319b53160e0bd5ce163eb8c4497b70d952ff9aca619687a7e0c950b696d7bc8d","source_width":64,"source_height":64,"has_alpha_channel":true,"total_pixel_count":4096,"transparent_pixel_count":0,"is_fully_opaque":true},"file_refs":[{"role":"primary","name":"upward_burst.png","mime":"image/png","blob_sha256":"319b53160e0bd5ce163eb8c4497b70d952ff9aca619687a7e0c950b696d7bc8d","size_bytes":8249,"technical_facts":{"mime":"image/png","size_bytes":8249,"sha256":"319b53160e0bd5ce163eb8c4497b70d952ff9aca619687a7e0c950b696d7bc8d","source_width":64,"source_height":64,"has_alpha_channel":true,"total_pixel_count":4096,"transparent_pixel_count":0,"is_fully_opaque":true}}],"frame_map":{"mode":"single","frames":[{"key":"f00","index":0,"source_file":"primary","rect":{"x":0,"y":0,"width":64,"height":64},"empty":false}]},"sequences":[],"frame_structure_summary":{"mode":"single","slot_count":1,"empty_slot_count":0,"cell_width":64,"cell_height":64},"metadata":{"title":"向上爆发","summary":"向上爆发静态图","description":"同名静态图，图案从下向上展开，全部不透明。","tags":["向上爆发","灰白","爆发"]},"draft_previews":[{"preview_id":"dpv_0123456789abcdef0123456789abcdef","kind":"frame","asset_id":"draft:018f4c2a-0000-7000-8000-0000000000cc:0","version_id":"draft","background":"checkerboard","width":80,"height":96,"processor":{"id":"shiori-frame-preview","version":"1"},"frames":[{"index":0,"label":1,"frame_key":"f00","empty":false,"source_rect":{"x":0,"y":0,"width":64,"height":64},"preview_rect":{"x":8,"y":24,"width":64,"height":64},"fingerprint":"fp1_example","pixel_sha256":"4f9a7f218c8cf9979b1f53add76f85ab58fd7ac6cdd0a6037db706c75f74eadf"}]}]}}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

失败示例（网格越界，逐项错误；源图高 120 时 `f04` 越界）：

```json
{"protocol_version":"1","id":"r18","ok":true,"result":{"draft_id":"018f4c2a-0000-7000-8000-0000000000cd","expires_at":"2026-12-17T11:00:00Z","items":[{"index":0,"source":"bad/atlas.png","ok":false,"error":{"code":"invalid_request","message":"grid slot f04 is outside source bounds","retryable":false,"details":{"reason":"grid_out_of_bounds","slot_index":4,"frame_key":"f04","column":0,"row":1,"rect":{"x":0,"y":64,"width":64,"height":64},"source_width":256,"source_height":120}},"warnings":[]}],"success_count":0,"failure_count":1,"status":"failed"}}
```

请求级失败示例（档位不足）：

```json
{"protocol_version":"1","id":"r19","ok":false,"error":{"code":"capability_required","message":"full_content_write capability required","retryable":false,"details":{"required_tier":"full_content_write","present_tier":"read_only","method":"assets.import.plan"}}}
```

阶段 5.2A 的 `timed_media` 导入：`mp4`/`mov`/`webm`/`mkv`/`avi`/`ogg`/`wav`/`mp3`/`flac`/`m4a`/`aac` 按格式注册表探测为 `timed_media`，保留原始容器字节为一个文件包（不解码为 PNG），由受控 `ffprobe` 探测轨道与默认视频轨的逐帧时间戳并写入派生 `timed_tracks`/`media_frames`。`ffprobe` 或 `ffmpeg` 任一缺失时导入仍成功，`parse_state = preview_state = "tool_missing"`，并为每个缺失工具写入 `tool_missing` 警告（`details.tool` 为 `ffprobe`/`ffmpeg`）；`ffprobe` 可用而 `ffmpeg` 缺失时仍保留已探测轨道/帧元数据，但预览、导出帧抽取和另存不可用（`previews.timed`/导出/另存返回 `tool_missing`，`tool = "ffmpeg"`）；`ffprobe` 缺失时轨道无法探测。容器损坏时导入成功但 profile 为 `failed` 并带 `timed_probe_failed` 警告；源文件始终可按 `content.read` 读取与 `source_files` 导出。缺字段回退（如容器时长）产生稳定 warning；纯音频无视频轨导入成功且 `preview_state = "partial"`、警告 `no_video_track`；`disposition.attached_pic = 1` 的封面视频流被视为附件，不分配视频轨且不参与帧采样，带封面的音频容器仍按纯音频处理。`rotation` 归一化到 0/90/180/270，其他角度按 0 处理并写 `unsupported_rotation` 警告（`details` 含 `raw_rotation` 与 `rotation = 0`）。`content.inspect` 返回 `tracks` 与工具实际版本；帧派生物按版本清理。

### 8.9 `assets.import.commit`

- 通道：data（需 `full_content_write`）或 admin；写命令，支持幂等键。
- 参数 `ImportCommitParams { draft_id }`。前置条件：草稿由同一主体/会话创建、未过期、未提交且非空；否则 `not_found`（不可见/不存在/过期）或 `conflict`（`reason = "draft_already_committed"`，附原 `job_id`）或 `invalid_request`（`draft_empty`）。
- 行为：短事务持久化 `queued` 任务（`kind = import_commit`，`owner = admin` 且 `library_visible = true`，或 `owner = session` 且 `library_visible = false`），返回 `ImportCommitResult { job_id, draft_id, status: "queued" }`；上传来源草稿在提交受理事务中把上传会话标记 `consumed` 并记录 `consumed_job_id`，提交前复核上传状态仍为 `sealed`（否则 `conflict`，`reason = "upload_unavailable"`）；worker 异步逐项：
  1. 重新授权导入根并核对 `source` 与每个 `files[].source` 的源文件字节（SHA-256 与长度）；根已移除 → 逐项 `out_of_scope`（`reason = "root_not_authorized"`）；上传会话在提交后取消/被清理按文件缺失处理；任一文件消失 → `not_found`；内容变化 → 逐项 `conflict`（`reason = "source_changed"`，附实际哈希与该文件的 `source`/`file_role`/`file_ordinal`）。导入条目按草稿中的 `placement` 写入资产初始位置。
  2. 对所有文件逐一 Blob 暂存、校验、原子落位（7.2，事务外）；全部完成后再进入权威事务。
  3. 逐项事务：创建 Asset（新 UUID）、初始 Version（`version_number = 1`，`origin = "import"`）、全部 FileRef（`primary` 名称取主源文件名、ordinal 0；附加文件名称取 `name` 或源文件名，按 `(role, ordinal)` 保存）、每个 FileRef 的技术事实与 `relative_path`（非 PNG 包）、版本级 `technical_facts`（取 `primary`）、FrameMap、Sequence、默认序列、非 PNG 包的 `content_profiles`/`content_units`（派生）、元数据修订 1 与历史（`FieldSource.kind = "import"`）、审计、outbox、事件 `asset.created`，并在同一事务写入该任务条目结果（避免重复创建）。
  4. 任务终态：全部成功 `succeeded`；部分 `partial`；全部失败 `failed`；`JobView.result = {"import_commit": ImportCommitJobResult}`，其中 `items` 按原始 manifest 下标升序列出全部清单项（含预检失败项），每项 `index`（原始 manifest 下标）、`source`、`ok`、`asset_id?`、`version_id?`、`error?`；预检失败项的 `error` 与 `assets.import.plan` 对应项一致（例如 `unsupported_type`），`success_count`/`failure_count` 按其计入；任务 `progress.total` 为原清单项数（成功项与预检失败项之和），任务状态按 §7.4 的逐项成功/失败判定。预检失败项在首次运行即写为失败结果，重试/恢复不改变其索引与错误。
- `timed_media` 草稿不把完整逐帧/轨道派生结果写入 `plan_json`，仅保存 source 摘要与内容延迟标记；worker 在核对不可变源包哈希后重新探测并写入派生 profile/轨道/帧（源变化仍返回 `source_changed`），预演与提交按同一源字节与规则保持一致。
- 草稿在提交受理后失效；草稿预览 ID 变为不可用（`not_found`）。成功后资产以新版本可查；失败条目无资产创建。预检失败项与提交时源文件变化/缺失等运行失败项都保留在逐项结果中，`get_job` 可逐项核对原索引与错误。重试同键返回同一 `job_id`（任务已为 `partial`/`failed` 终态时同样复用原任务）；同草稿不同键返回 `conflict`。
- 错误：`not_found`、`conflict`、`invalid_request`、`capability_required`、`rate_limited`。

成功示例：

```json
{"protocol_version":"1","id":"r20","ok":true,"result":{"job_id":"018f4c2a-0000-7000-8000-0000000000bb","draft_id":"018f4c2a-0000-7000-8000-0000000000cc","status":"queued"}}
```

失败示例（重复提交同草稿不同幂等键）：

```json
{"protocol_version":"1","id":"r21","ok":false,"error":{"code":"conflict","message":"draft was already committed","retryable":false,"details":{"reason":"draft_already_committed","job_id":"018f4c2a-0000-7000-8000-0000000000bb"}}}
```

### 8.10 `assets.get`

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数 `AssetsGetParams { items: AssetGetRequest[], include_suggestions?: bool }`，每项 `{ asset_id, version_id? }`（1–100 项）。`version_id` 省略时读取当前版本；指定旧版本可复现历史。`include_suggestions` 默认 `false`；为 `true` 时每项附带当前版本的机器建议（`suggestions`）。
- 结果 `AssetsGetResult { items, success_count, failure_count, status }`；每项 `{ asset_id, ok, error?, asset?, suggestions? }`，`asset: AssetView`。
- 行为：`AssetView` 包含资产级 `lifecycle`（可查看 `trashed` 资产以显示状态；`purged`/不存在返回 `not_found`）、当前位置、当前版本 ID、所选版本 ID、当前 `metadata_revision` 与元数据（含字段来源、修订历史）、所选 `VersionView`、时间戳。由 `assets.save_as` 创建的资产额外携带 `derivation: {source_asset_id, source_version_id, selection, processor: {id, version}, params, source_delivery_id?, source_delivery_item_index?, created_at}`（来自 `asset_derivations`；其他资产省略该字段；`selection`、`params` 为规范化 JSON 对象）。元数据始终是资产级当前元数据，不随所选旧版本回退。`metadata.fields` 含 `relations` 与 `collections`；`field_sources` 条目带 `review_status`，AI 写入与自动晋升的字段为 `unreviewed`。`AssetGetItemResult.suggestions?: MachineSuggestions`（仅在请求且存在有效建议时）：
  - `semantic?`：当前版本与当前生效 provider/model/version 及当前语义输入摘要匹配的有效语义建议（含部分覆盖聚合结果）的 `{summary?, description?, tags, applicable_scenes, avoid_scenes, stage_hints?, confidence?, coverage: "full" | "partial", frames_seen: [string]}`；
  - `source?`：`{provider_id, model, model_version, input_digest}`；
  - `ocr_frame_count?`：当前有效 OCR 结果的帧数（为 0 时省略）。
  机器建议属于派生层，永不计入 `missing_fields` 或覆盖率中的权威描述。逐项错误 `not_found`（资产不存在/版本不属于该资产/已清除）或 `invalid_request`。
- 错误详情不泄露不可见内容：不存在的结果项统一 `not_found`。请求级错误：`invalid_request`（批大小/空批/未知字段）、`unauthenticated`。

成功示例（节选 `frame_map` 帧列表；完整结构见 `crates/shiori-api` 的 `AssetView`）：

```json
{"protocol_version":"1","id":"r22","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"asset":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","asset_class":"frame_sequence","lifecycle":{"status":"active"},"placement":{"path":"/"},"current_version_id":"018f4c2a-0000-7000-8000-000000000002","selected_version_id":"018f4c2a-0000-7000-8000-000000000002","metadata_revision":1,"metadata":{"revision":1,"fields":{"title":"向上爆发","summary":"灰白能量从下向上展开的序列","description":"向上爆发系列，灰白能量从底部向上展开。","tags":["向上爆发","灰白","爆发"]},"field_sources":{"title":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"summary":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"description":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"tags":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"}},"history":[{"revision":1,"at":"2026-12-17T10:00:00Z","source":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"changes":[{"field":"title","before":null,"after":"向上爆发"},{"field":"tags","before":null,"after":["向上爆发","灰白","爆发"]}]}]},"version":{"version_id":"018f4c2a-0000-7000-8000-000000000002","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_number":1,"origin":"import","created_at":"2026-12-17T10:00:00Z","created_by":{"kind":"human","principal_id":"local-admin"},"file_refs":[{"role":"primary","name":"upward_burst.png","mime":"image/png","blob_sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","size_bytes":5347}],"technical_facts":{"mime":"image/png","size_bytes":5347,"sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","source_width":256,"source_height":128,"has_alpha_channel":true,"total_pixel_count":32768,"transparent_pixel_count":30402,"is_fully_opaque":false},"frame_map":{"mode":"grid","grid":{"columns":4,"rows":2,"origin":[0,0],"cell":[64,64],"gap":[0,0],"order":"row_major"},"frames":[{"key":"f00","index":0,"source_file":"primary","rect":{"x":0,"y":0,"width":64,"height":64},"empty":false},{"key":"f04","index":4,"source_file":"primary","rect":{"x":0,"y":64,"width":64,"height":64},"empty":false},{"key":"f07","index":7,"source_file":"primary","rect":{"x":192,"y":64,"width":64,"height":64},"empty":true}]},"sequences":[{"name":"default","frames":["f00","f01","f02","f03","f04","f05","f06"],"fps":12.0,"loop":false}],"default_sequence":"default","frame_structure_summary":{"mode":"grid","slot_count":8,"empty_slot_count":1,"cell_width":64,"cell_height":64,"playback_frame_count":7,"fps":12.0,"loop":false,"default_sequence":"default"}},"created_at":"2026-12-17T10:00:00Z","updated_at":"2026-12-17T10:00:00Z"}}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

失败示例（批量部分成功）：

```json
{"protocol_version":"1","id":"r23","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000099","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}],"success_count":0,"failure_count":1,"status":"failed"}}
```

### 8.11 `assets.update_metadata`

> 基线冲突合并见 §8.69 `assets.merge_metadata`；三方合并复用本节字段策略、人工值保护、字段来源、历史、审计与事件语义。

- 通道：data（需 `metadata_write`）或 admin；写命令，支持幂等键（`dry_run = true` 不写记录）。
- 参数 `UpdateMetadataParams { dry_run?: bool, atomic?: bool, approval_id?: string, items: UpdateMetadataItem[] }`（1–100 项）；每项：
  - `asset_id`、`expected_metadata_revision`（必填，必须等于当前资产 `metadata_revision`）、可选 `expected_version`（若提供必须等于当前 `current_version_id`）、可选 `mode`（`merge`（默认）或 `fill_missing`，见下）、`patch: MetadataPatch`。
- `approval_id` 为阶段 3.2 增加的可选字段，用于携带 §8.41 中 `assets.update_metadata` 单项受限字段审批；`dry_run = true` 时提供 `approval_id` 返回 `invalid_request`（`field = "approval_id"`，`reason = "not_allowed_with_dry_run"`）；提供 `approval_id` 时请求必须恰为单项，多项返回 `invalid_request`（`field = "items"`，`reason = "single_item_required"`）且不写状态。审批校验与错误优先级见 §8.41。
- `MetadataPatch` 可写字段：`title`、`summary`、`description`、`category`、`series`、`applicable_scenes`、`avoid_scenes`、`notes`、`tags_add`、`tags_remove`、`relations_add`、`relations_remove`。字段语义：
  - 标量字段出现即替换为给定字符串（不提供则不变；不支持清空，`null` 视为类型错误）；列表字段出现即整体替换；标签按 `tags_add` 增、`tags_remove` 删合并（标签先 trim 并按 §7.1 归一化，空串无效；结果保持既有顺序并在末尾追加新标签；同一标签同时出现在 `tags_add` 与 `tags_remove`（按归一化后比较）返回 `invalid_request` / `tag_conflict`）。
  - 资产关系：`relations_add` / `relations_remove` 为 `[{kind, asset_id}]`（每个列表 ≤ 64 项）；`kind` 取 `variant_of`、`alternative_to`、`references`，其他值（含保留给另存操作的 `derived_from`）为逐项 `invalid_request`（`field = "relations"`，`reason = "invalid_relation_kind"`）。`asset_id` 必须是存在且未清除的其他资产：引用自身 → `invalid_value` / `self_relation`；目标不存在或已清除 → 逐项 `not_found`（`details.target_asset_id` 指出目标）；目标处于回收站时允许建立关系。同一补丁内先应用 `relations_remove` 再应用 `relations_add`；关系按 `(kind, asset_id)` 唯一，结果按 `kind` 升序（`alternative_to` < `derived_from` < `references` < `variant_of`）、再 `asset_id` 升序保存。
  - 未知键、只读事实字段（如 `sha256`、`width`、`lifecycle`、`has_alpha_channel`）以及集合成员字段 `collections`（只能经 `collections.update` 修改）产生逐项 `invalid_request`，`details = {field, reason: "field_not_writable"}`。对误用 `tags`/`relations`/`collections` 作为补丁键，Core 的错误消息会指出应改用的增量键或命令（`tags_add`/`tags_remove`、`relations_add`/`relations_remove`、`collections.update`），仍保持 `details.field` 与 `reason = "field_not_writable"`；其他未知字段消息不变。类型错误产生逐项 `invalid_request`（`field`、`reason: "invalid_type"`）。导入 manifest 的 `metadata` 同样只接受 §9.1 列出的 9 个字段：带 `relations` 或 `collections` 的导入项在 `assets.import.plan` 中逐项返回同样的 `invalid_request`。
  - 长度限制：`title` ≤ 256，`summary` ≤ 1024，`description` ≤ 8192，其余字符串 ≤ 1024；`applicable_scenes`/`avoid_scenes`/`tags`/`relations` 每项列表 ≤ 64 个元素，每个标签 ≤ 64 字符。超限逐项 `invalid_request`（`reason: "too_long"`）。
- **字段策略**：10 个描述性字段（含 `tags`、`relations`）各受库级字段策略约束（§8.27）。管理员通道不受限制；data 通道调用者对 `mode = "restricted"` 且自身主体类型不在 `allowed_kinds` 中的字段写入时，该条目失败为 `out_of_scope`（`details = {field, reason: "field_restricted", allowed_kinds}`，多个受限字段时 `fields` 一并列出）。当 `approval_policy.restricted_field_approval = true`、请求非 `dry_run` 且未提供有效 `approval_id` 时，Core 为该失败条目创建或复用单项审批（动作 `assets.update_metadata`）并在该条目 `error.details` 追加 `approval_required: true`、`approval_action: "assets.update_metadata"`、`approval_id`、`expires_at`；`dry_run` 或策略关闭时不创建审批也不追加这些字段；`approval_required` 场景的完整规则见 §8.41。携带匹配且已批准的 `approval_id` 重发同一单项请求时，只对该审批绑定的单项/字段放行字段策略限制（字段策略、人工值保护、关系目标等其余检查仍执行并重新核对预览摘要）。
- **人工值保护**：data 通道的 AI 主体（`principal.kind = "ai"`）不能改写当前来源 `kind` 为 `human` 或 `admin` 且当前值非缺失的字段（缺失定义同 `missing_fields`）；违反时条目失败为 `conflict`（`details = {reason: "human_value_protected", fields: [...]}` 列出全部被拒字段）。人类会话与管理员通道不受此限制。`fill_missing` 模式下非缺失字段一律跳过，不触发该错误。
- **仅补缺失模式**（`mode = "fill_missing"`，用于分批补标）：补丁中当前权威值非缺失的字段不被修改并列入结果的 `skipped_fields`；`tags` 非缺失时 `tags_add`/`tags_remove` 同样跳过；`relations` 非缺失时增删同样跳过；其余缺失字段按补丁写入。补丁涉及的字段全部被跳过时条目为 `unchanged`（`dry_run` 时 `would_unchanged`）。
- 逐项前置与结果（按此顺序判定，不满足即返回，不修改任何权威状态）：
  - 补丁解析错误（未知/只读字段、类型、长度、关系种类）→ 逐项 `invalid_request`；资产不存在/已清除 → `not_found`；资产处于 `trashed` → `conflict`（`reason = "asset_not_active"`）；`metadata_revision` 不符 → `stale_revision`（`details.current = {metadata_revision, metadata}`）；`expected_version` 不符 → `stale_version`（`details.current = {asset_id, current_version_id, version}` 摘要）；随后依次判定字段策略、人工值保护、关系目标存在性。
  - 无实际字段变化：`status = "unchanged"`、`applied = false`、`changed_fields = []`、不递增修订、不写历史/审计；若请求带幂等键仍记录该成功响应供重放；`dry_run` 时为 `would_unchanged`。
  - 有变化且 `dry_run = true`：`status = "would_update"`、`applied = false`，返回该条目应用前的 `metadata_revision` 与 `metadata`（未提交），`changed_fields` 为将变化字段；逐项按批量顺序在虚拟状态上模拟（参见 §6.3），不提交权威/审计/幂等记录。
  - 有变化且正式执行：`status = "updated"`、`applied = true`、`metadata_revision = 旧 + 1`；在事务中更新字段、对应 `field_sources`（`kind` 取 `ai`（会话主体为 AI）、`human`（人类会话）、`admin`（管理员通道）、`system`；`session_id`/`adapter`/`principal_id` 按调用者填写；`based_on_version_id` 为提供的 `expected_version`；`written_at` 为提交时间；`review_status` 为 `unreviewed`（AI）或 `accepted`（人类与管理员）；未涉及字段的来源与复核状态保持不变；对 `tags` 的显式写入同时把所有当前仍归属晋升的标签标记为已被显式接管（§8.29））、追加修订历史条目（changes 按固定字段顺序 `title, summary, description, category, series, applicable_scenes, avoid_scenes, notes, tags, relations`）、审计、outbox `derived.metadata_stats`、事件 `asset.metadata_updated`，并按文本向量策略调度受影响的文本向量。
- **`atomic`**：语义见 §6.2。任一条目失败时整批不写入，顶层 `conflict` 的 `details.failures[]` 给出每个失败条目的完整错误。
- 结果 `UpdateMetadataResult`：`dry_run`、`atomic`、`items`（`asset_id`、`ok`、`error?`、`applied`、`status`、`changed_fields`、`skipped_fields?`（仅 `fill_missing` 模式且有跳过字段时出现）、`metadata_revision?`、`metadata?`）、`success_count`、`failure_count`、`status`。`assets.revert_metadata` 复用同一结果形状（不出现 `skipped_fields`）。
- 逐项错误不阻断其他项（未声明 `atomic` 时）；`status` 为 `succeeded`/`partial`/`failed`。携带 `approval_id` 的请求在成功执行后于同一权威事务把对应审批置为 `consumed`，并在本次命令审计中记录 `approval_id`（§8.41）。

成功示例（`dry_run: true`）：

```json
{"protocol_version":"1","id":"r24","ok":true,"result":{"dry_run":true,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":false,"status":"would_update","changed_fields":["title"],"metadata_revision":1}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

成功示例（仅补缺失模式；`summary` 已有值被跳过，`description` 缺失将写入）：

```json
{"protocol_version":"1","id":"r24b","ok":true,"result":{"dry_run":true,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":false,"status":"would_update","changed_fields":["description"],"skipped_fields":["summary"],"metadata_revision":1}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

失败示例（修订冲突）：

```json
{"protocol_version":"1","id":"r25","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"stale_revision","message":"metadata revision changed","retryable":false,"details":{"current":{"metadata_revision":3,"metadata":{"revision":3,"fields":{"title":"人工标题"}}}}},"applied":false,"status":"failed","changed_fields":[]}],"success_count":0,"failure_count":1,"status":"failed"}}
```

失败示例（AI 主体改写人工字段）：

```json
{"protocol_version":"1","id":"r25b","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"conflict","message":"field value written by a human cannot be overwritten by an AI session","retryable":false,"details":{"reason":"human_value_protected","fields":["description"]}},"applied":false,"status":"failed","changed_fields":[]}],"success_count":0,"failure_count":1,"status":"failed"}}
```

失败示例（整体原子批次中止；第 2 项受限字段、第 3 项修订过期，整批未写入）：

```json
{"protocol_version":"1","id":"r25c","ok":false,"error":{"code":"conflict","message":"atomic batch aborted","retryable":false,"details":{"reason":"atomic_batch_aborted","failures":[{"item_index":1,"asset_id":"018f4c2a-0000-7000-8000-000000000002","error":{"code":"out_of_scope","message":"field is restricted by policy","retryable":false,"details":{"field":"notes","reason":"field_restricted","allowed_kinds":["human"]}}},{"item_index":2,"asset_id":"018f4c2a-0000-7000-8000-000000000003","error":{"code":"stale_revision","message":"metadata revision changed","retryable":false,"details":{"current":{"metadata_revision":4,"metadata":{"revision":4,"fields":{}}}}}}]}}}
```

### 8.12 `assets.replace_content`

- 通道：data（需 `full_content_write`）或 admin；写命令；**MVP 同步执行**，支持幂等键与 `dry_run`。适用于小/中等文件；超过限制在参数校验时拒绝，不阻塞其他请求（耗时的解码、暂存和哈希在事务外执行）。
- 参数 `ReplaceContentParams { asset_id, expected_version, root_id?, upload_id?, source, files?, frame_structure?, reuse_frame_structure?, dry_run? }`：
  - `expected_version` 必须等于资产当前版本，否则 `stale_version`（`details.current` 含当前版本摘要），不修改任何状态；
  - `root_id` 与 `upload_id` 必须且只能提供一个；`root_id` + `source` 与可选 `files[]` 按 8.8 的受控导入根规则解析和校验，`upload_id` 按 8.8 的上传会话规则（须 `sealed`、data 通道仅限绑定自身会话且 admin 所有会话不可用、admin 通道可使用任意上传会话、路径在暂存目录内）；每个文件限制同 8.8，角色规则与多文件 FileRef 语义同 8.8；上传来源在正式执行提交后标记 `consumed` 并可在提交后清理暂存（同步调用期间已完成读取/落位）；`dry_run` 不消耗上传；
  - 默认**不复用旧帧结构**：`frame_structure` 省略且 `reuse_frame_structure` 未为 true 时新版本为 `single`（整个新图为一个内容单位）。提供 `frame_structure` 时按第 9 节针对新文件尺寸校验（`grid`/`explicit`/`files` 需重新给出 `sequences`，不继承旧 Sequence/FPS/时长/循环）。`reuse_frame_structure = true` 时必须省略 `frame_structure`（两者同时出现为 `invalid_request`，`reason = "conflicting_frame_structure_options"`），Core 以当前版本的 FrameMap/Sequence 为候选，逐帧校验文件角色/序号存在、矩形在对应新文件边界内、旋转/裁边/源尺寸/pivot 合法，并重新计算摘要与警告；任一项不兼容返回 `invalid_request`（`details.reason` 与 §9.1 对应帧错误一致，含 `slot_index`/`frame_key`/`source_file_ordinal`）；通过后新版本复用该结构与序列，并在审计详情记录 `reused_frame_structure = true`。`asset_class` 随新版本帧结构更新（`single` → `static_image`，其余 → `frame_sequence`）。旧版本及其 FrameMap/Sequence 保留。
  - 元数据属于资产级，保持不变且不递增 `metadata_revision`；例外是换版失效：按 §8.29 失效基于旧版本晋升的标签，并按 §7.1 清除基于旧版本的 AI 描述性字段（`field_sources.kind = "ai"` 且 `based_on_version_id` 不是新版本或缺失），由 Core 写新修订、历史、审计与事件；人工/管理员/导入字段保留。
- **非静态图文件包（阶段 5.1，2026-12-31 扩展）**：主文件按上述格式探测；静态图（PNG/JPEG/PSD）继续走静态图替换路径；非静态图条目使用文件包解析管线重新解析并生成新版本内容 profile/units，旧版本内容派生行在同一事务清理，`frame_structure` 仅允许省略或 `none`（`reuse_frame_structure = true` 对非静态图为逐项/请求级 `invalid_request`，`reason = "frame_structure_not_applicable"`）；`asset_class` 随解析结果更新。
- 行为：
  - 资产不存在/已清除：`not_found`；资产被移入回收站：`conflict`（`reason = "asset_not_active"`）；同旧 Blob 也创建新版本（新 `version_id`、`version_number = 旧最大 + 1`、`origin = "replace_content"`）。
  - `dry_run = true`：校验、读取并计算技术事实与帧结构，不写权威/Blob 引用/审计/幂等记录；返回 `applied = false`、`current_version_id = previous_version_id`、`plan: PlannedVersion { asset_class, technical_facts, file_refs, frame_map, sequences, frame_structure_summary }`、`warnings`。
  - 正式执行：暂存校验所有文件的 Blob → 短事务插入新 Version/全部 FileRef 与每文件技术事实/版本级技术事实/FrameMap/Sequence，更新 Asset 当前版本/类别/`updated_at`，写审计、outbox（包含 `derived.version_stats` 与 `derived.preview`，供后台默认预览生成）、事件 `asset.version_created`、幂等结果。返回 `applied = true`、`current_version_id = new_version_id`、`version: VersionView`；`plan` 省略。失败不改变资产，遗留孤立 Blob 由 GC 清理；旧版本预览、Blob 与缓存保持不变。
- 结果 `ReplaceContentResult`：`asset_id`、`dry_run`、`applied`、`previous_version_id`、`current_version_id`、`new_version_id?`、`version?`、`plan?`、`warnings[]`。
- 错误：`stale_version`、`not_found`、`conflict`、`invalid_request`、`unsupported_type`、`out_of_scope`、`capability_required`。幂等键重放返回原结果；`dry_run` 不记录幂等。

成功示例：

```json
{"protocol_version":"1","id":"r26","ok":true,"result":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","dry_run":false,"applied":true,"previous_version_id":"018f4c2a-0000-7000-8000-000000000002","current_version_id":"018f4c2a-0000-7000-8000-000000000003","new_version_id":"018f4c2a-0000-7000-8000-000000000003","warnings":[]}}
```

失败示例（版本过期）：

```json
{"protocol_version":"1","id":"r27","ok":false,"error":{"code":"stale_version","message":"asset version changed","retryable":false,"details":{"current":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","current_version_id":"018f4c2a-0000-7000-8000-000000000003","version_number":2}}}}
```

### 8.13 `assets.trash` / `assets.restore`

- 通道：data（需 `full_content_write`）或 admin；写命令；支持幂等键与 `dry_run`。
- 参数 `LifecycleBatchParams { dry_run?: bool, approval_id?: string, items: LifecycleItemRequest[] }`（1–100 项）；每项 `{ asset_id, expected_version?, placement? }`；`placement` 仅 `assets.restore` 允许（`trash` 提供为逐项 `invalid_request`，`reason = "field_not_allowed"`）。`expected_version` 提供时必须等于当前版本，否则逐项 `stale_version`。`approval_id` 仅 `assets.trash` 允许（`restore` 提供为请求级 `invalid_request`，`field = "approval_id"`，`reason = "field_not_allowed"`），用于携带 §8.41 中越过批量删除阈值的审批；`dry_run = true` 时提供 `approval_id` 返回 `invalid_request`（`reason = "not_allowed_with_dry_run"`）。
- **批量删除审批**：`dry_run = false` 且本次请求按顺序模拟后实际将 `active` 转 `trashed` 的唯一资产数超过 `approval_policy.bulk_delete_threshold` 且未提供匹配的已批准 `approval_id` 时，在写入前以请求级 `out_of_scope` 拒绝（`details` 见 §8.41）；`dry_run = true` 仍按正常逐项预演返回，并在顶层结果附可选的 `approval_required`、`approval_action`、`policy`、`threshold`、`planned_changes`、`preview_digest`（不创建审批）。阈值按实际 `active→trashed` 的唯一资产数计算，重复条目和已处于回收站/失败预检的条目不计入。
- 行为：
  - `trash`：`active` → `trashed`，记录 `trashed_at = now`、`trashed_at_epoch = now`、`purge_after = trashed_at + trash_retention_seconds`（默认 604800s）；已是 `trashed` 返回 `ok = true`、`changed = false`、`status = "unchanged"`（保留原时间）；`purged` 返回逐项 `not_found`（`details.reason = "asset_purged"`），不存在返回 `not_found`（`details = {}`）。
  - `restore`：`trashed` → `active`（清除 `trashed_at`/`trashed_at_epoch`/`purge_after`/`purge_after_epoch`），即使已过 `purge_after` 但尚未物理清除也允许；已是 `active` 返回 `unchanged`；`purged`/不存在同上返回 `not_found`（`asset_purged`/空）。
  - restore 恢复位置检查：目标位置为请求的 `placement`（需符合 §7.1，非法逐项 `invalid_request`/`invalid_placement_path`）或资产的既有 `placement`。目标为非根路径且当前有另一个活跃资产占用时逐项 `conflict`（`reason = "placement_conflict"`，`details.current_asset_id`、`details.placement`）；该资产保持回收站状态与位置。允许在恢复请求中显式提供新的 `placement` 以避开冲突。
  - `dry_run = true`：校验但不写；有变化时 `applied = false`、`changed = true`、`status = "would_trash"`/`"would_restore"`，`lifecycle` 为当前状态，`purge_after` 为计划值（trash）或省略（restore）；无变化时 `status = "unchanged"`。同批后续条目看到前项模拟产生的生命周期与位置占用（§6.3）。正式写入时 `applied = true`，`lifecycle` 为结果状态，trash 时 `purge_after` 同时填入。逐项 `status` 失败时 `"failed"`。
  - 事务写审计、outbox 与事件 `asset.trashed` / `asset.restored`；`trash` 写 `derived.lifecycle_stats`，`restore` 为当前版本写 `derived.metadata_stats`、`derived.version_stats` 与 `derived.preview` 以安排派生/索引刷新；检索立即不再返回 `trashed` 资产（active-only 过滤在 Top-K 前生效）。
- 结果 `LifecycleBatchResult { dry_run, items, success_count, failure_count, status, approval_required?, approval_action?, policy?, threshold?, planned_changes?, preview_digest? }`；每项 `{ asset_id, ok, error?, applied, changed, status, lifecycle?, purge_after?, placement? }`；`placement` 在成功恢复或移动后给出结果位置。带 `approval_id` 的成功 `trash` 请求在同一权威事务消耗对应审批并在审计中记录 `approval_id`。

成功示例（trash）：

```json
{"protocol_version":"1","id":"r28","ok":true,"result":{"dry_run":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"changed":true,"status":"trashed","lifecycle":{"status":"trashed","trashed_at":"2026-12-17T10:10:00Z","purge_after":"2026-12-24T10:10:00Z"},"purge_after":"2026-12-24T10:10:00Z"}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

成功示例（restore，同形）：

```json
{"protocol_version":"1","id":"r28b","ok":true,"result":{"dry_run":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"changed":true,"status":"restored","lifecycle":{"status":"active"}}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

失败示例（批量部分成功，版本过期）：

```json
{"protocol_version":"1","id":"r29","ok":true,"result":{"dry_run":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"stale_version","message":"asset version changed","retryable":false,"details":{"current":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","current_version_id":"018f4c2a-0000-7000-8000-000000000003","version_number":2}}},"applied":false,"changed":false,"status":"failed"}],"success_count":0,"failure_count":1,"status":"failed"}}
```

### 8.14 `assets.search`

- 通道：data/admin；最低档位：`read_only`；只读。只返回 `active` 资产的**当前版本**；生命周期与范围过滤在 Top-K 之前完成，已移入回收站或已清除的资产不会返回，即使派生索引滞后。混合检索在每条召回路径的 Top-K 之前应用同一份范围、权限、生命周期、当前版本与显式/解析硬过滤候选集；子集外的派生语义、过期向量与过期特征不会参与召回、重排或计数。
- 参数 `SearchParams`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `query` | string? | 自然语言或关键词；省略时仅按结构化条件检索 |
| `filters` | `SearchFilters` | 结构化硬过滤，见下 |
| `limit` | u32? | 默认 10，范围 1–50；超出 `invalid_request` |
| `cursor` | string? | 不透明分页游标；绑定查询、`filters`、`limit` 与 `result_level`；无效/不匹配返回 `invalid_request`（`reason = "invalid_cursor"`） |
| `preview` | `SearchPreviewRequest?` | 请求卡片预览引用/内联预览 |
| `result_level` | `"asset" \| "frame"`? | 默认 `asset`：按资产分组返回每资产一张卡；`frame`：按帧返回帧级卡片。其他值 `invalid_request` |

- `SearchPreviewRequest`：`{kind, background?, inline?, columns?, max_size?}`（`kind`/`background`/`columns` 规则同 §8.16 与 §9.3；不支持 `frame_selector`）。`max_size` 可选 16–2048（越界 `invalid_request`/`field = "max_size"`/`reason = "out_of_range"`）：设置后每张卡片的 `PreviewRef.max_size` 记录该上限，内联 PNG 使用缩略字节，`MAX_INLINE_PREVIEW_BASE64_BYTES` 预算按缩略 base64 计算；完整预览缓存与派生索引仍记录完整 PNG 摘要。`preview` 为每张匹配卡片独立生成一张编号预览（不是跨卡合成的总拼图）；`inline = true` 时 `SearchResult` 另返回 `inline_preview_returned`/`inline_preview_omitted`（见下表），未请求内联时省略这两个字段。

`SearchFilters` 字段（全部可选；未传则不筛）：

| 字段 | 含义与未知语义 |
|---|---|
| `asset_class` | 精确匹配 `static_image` / `frame_sequence` |
| `mime` | 精确匹配 MIME（如 `image/png`） |
| `format_id` | 精确匹配当前版本内容 profile 的格式标识（如 `csv`/`aseprite_json`）；无 profile 的非 PNG 资产与 PNG 资产（`png` 仅作能力展示，不作为存储 profile 过滤）不匹配显式格式过滤；未知不匹配 |
| `format_subtype` | 精确匹配当前版本内容 profile 的子类型（如 `spreadsheets`/`csv`）；未知不匹配 |
| `model_family` | 精确匹配模型文件包家族：`3d` / `spine` / `live2d`；非模型或缺少模型 profile 的资产不匹配 |
| `model_action` | 精确匹配模型动作/动画名称（glTF/OBJ 动画、Spine animation、Live2D motion 名称；同名项按 `#<n>` 消歧后的名称）；未知不匹配 |
| `model_skin` | 精确匹配 Spine skin 或 glTF skin 名称；未知不匹配 |
| `model_expression` | 精确匹配 Live2D 表情名称；未知不匹配 |
| `model_material` | 精确匹配模型材质名称；未知不匹配 |
| `model_motion_group` | 精确匹配 Live2D 动作组名称；未知不匹配 |
| `width` / `height` | 精确匹配源文件宽/高（`source_width` / `source_height`） |
| `cell_size` | `{width, height}` 匹配单帧尺寸（`cell_width`/`cell_height`）；尺寸不一致或未知时排除 |
| `transparent` | `true` 要求 `transparent_pixel_count > 0`；`false` 要求 `transparent_pixel_count == 0`；按**实际透明像素**判定，不看 `has_alpha_channel` |
| `has_alpha_channel` | 源格式是否含 Alpha 通道 |
| `frame_structure_mode` | `single` / `grid` / `explicit` / `files` |
| `slot_count` | FrameMap 槽位数（含空槽） |
| `playback_frame_count` | 与 `fps`、`loop` 由**同一个** Sequence 同时满足；空帧若在序列中计入 |
| `fps` | 精确匹配序列 FPS（JSON number） |
| `loop` | 匹配序列循环标志 |
| `missing_fields` | 列出的**权威**元数据字段全部缺失（字段缺失、空串/纯空白或空列表）；允许字段名同可写元数据字段去掉 `tags_add/remove`，另加 `relations`（无关系视为缺失）与 `collections`（不属于任何集合视为缺失）；语义建议永不满足该条件 |
| `tags` | 资产必须包含全部列出的规范化标签（精确匹配，trim 并按 §7.1 归一化后） |
| `collection_ids` | 资产必须属于列出的每个集合（按 `collection_members`）；1–50 个 ID，空数组或超过 50 个 `invalid_request`；不存在或已删除的集合 ID 使候选为空 |
| `series` | 精确匹配 `metadata.series`（trim 后相等）；系列缺失的资产被排除 |
| `category` | trim 后精确匹配权威 `metadata.category`；缺失、空串或纯空白不匹配；非字符串 `invalid_request`（`field = "category"`，`reason = "invalid_type"`）；ACL 受限主体字段不可读返回 `out_of_scope`（`reason = "field_out_of_scope"`，`field = "category"`） |
| `rights_status` | `valid` / `expired` / `unknown`；由已知 `valid_until` 与测试时钟 `now_epoch` 派生：`valid_until` 已知且 `now >= valid_until` 为 `expired`，否则 `valid`；`valid_until` 未知为 `unknown`。未知不匹配显式 `valid`/`expired`；显式 `unknown` 仅命中 `valid_until` 未知的资产 |
| `rights_review_status` | 精确匹配已知的 `review_status`（`unknown`/`unreviewed`/`accepted`/`rejected`）；`review_status` 未知（`known = false`）不匹配 |
| `rights_license_scope` | 精确匹配已知的 `license_scope` 值；未知不匹配 |
| `rights_responsible_party` | 精确匹配已知的 `responsible_party` 值；未知不匹配 |
| `rights_missing_fields` | 列出的权利字段必须全部显式为未知（`known = false`）；字段名为 §8.56 的 7 个权利字段 |

**独立读取访问控制**：任何配置了规则的主体在 Top-K 前应用当前主体的资源、字段与集合可见范围（§8.57）；隐藏资产不进入候选、向量/词法路径或计数；不可读元数据/机器建议/OCR 不进入词法重建、文本向量输入、卡片、命中理由与摘要，卡片/证据/计数只反映可读资产与字段。显式 `missing_fields`、`tags`、`series`、`category`、`collection_ids` 或权利过滤字段不可读时返回 `out_of_scope`（字段不可读 `reason = "field_out_of_scope"`，集合不可读 `reason = "collection_out_of_scope"`，`field = "collection_ids"`）；集合成员按可见集合过滤。游标绑定当前 `access_generation`，规则变更后旧游标返回 `invalid_request`（`reason = "invalid_cursor"`）。未配置规则的主体保持既有全库读取。`admin` 通道绕过。

硬过滤通用规则：

- **未知事实不满足显式条件**：任何显式提供的条件要求资产确有该事实且取值相符；未知事实（例如静态图的 `playback_frame_count`/`fps`/`loop`，异构帧矩形的 `cell_size`，非帧文档/压缩包/不透明资产的 `slot_count`/单元格/透明/帧结构模式等帧事实）使资产被排除。不得把未知当作 `true`、`false` 或 `0` 匹配。条件未提供则不过滤。
- `filters` 中出现未知字段返回 `invalid_request`（`details.field`）。
- Top-K 先做权限/范围/生命周期过滤，再做 `effective_filters` 与各路召回/融合。

查询向量调用前和结果返回前校验会话，撤销或过期返回对应的 `unauthenticated`。检索期间目录或模型身份变更时，使用新快照重排，单次请求每路最多一次查询向量调用。连续三次快照失效返回 `conflict`，`reason = search_snapshot_changed`。响应代次对应实际用于排序的快照。

**查询理解（确定性，由 Core 执行，不生成 SQL）**：

- 当 `query` 去除首尾空白后与可见活跃版本的完整主文件名（含扩展名，忽略 ASCII 大小写）相同时，以完整名称作为唯一的 `terms` 项，仅做词法召回。保留显式 `filters`，跳过自然语言约束、软意图、查询向量与重排。词法 Top-K 先按原样同名、仅大小写不同、其余词法命中的顺序排序，组内沿用词法排序。资产卡和帧卡都沿用该顺序。其他查询按下列规则处理。
- Core 从 `query` 中确定性解析硬约束并归一化中英文别名；解析出的约束为 `parsed_constraints`，显式 `filters` 为 `explicit_filters`。二者按字段合并生成 `effective_filters`：显式字段始终覆盖解析字段，未显式提供的字段沿用解析结果。回显所有字段便于调用方纠正。
- 支持的确定性硬约束语法（中英文混用，大小写不敏感）：播放帧数（`7帧`/`7 frames`/`7-frame`/`frame count 7`/`帧数 7`）、FPS（`12fps`/`12 FPS`/`帧率 12`）、循环（`循环`/`loop`/`looping` vs `单次`/`一次`/`一次播放`/`once`/`play once`/`no loop`）、透明（`透明`/`transparent` vs `不透明`/`opaque`）、尺寸/单帧尺寸（`WxH`/`W×H`；附近有 `cell`/`单帧`/`帧尺寸`/`格子` 等记为 `cell_size`，有 `source`/`原图`/`源图` 等或默认记为 `width`+`height`；另支持 `width`/`height`/`宽`/`高` 加数值）、槽位数（`8 slots`/`8槽位`/`8格`）、帧结构模式（`grid`/`网格`/`图集`、`single`/`单图`/`静态图`、`explicit`/`显式`、`files`/`多文件`）、资产类型（`frame sequence`/`帧序列`、`static image`/`静态图`）以及显式标签语法（`tag:foo`/`标签:foo`/`tag=foo`）。约束片段不进入语义检索词。
- 软意图提取为 `soft_intents`：`{kind, value, term}`，`kind` 为 `color` / `direction` / `effect` / `scenario` / `stage` 等，`value` 归一化到稳定英文值（如 `color:gray-white`、`direction:up`、`effect:burst`、`scenario:underfoot`、`stage:peak`）；`frame_stage`（`start`/`peak`/`fade`）与 `frame_direction`（`up`/`down`/`left`/`right`）从这些意图中回显。受控词表别名命中记录在 `alias_matches`（`{canonical, matched}`），并把规范词加入 `terms`。
- 中文短词通过子串词法匹配与受控别名兜底；中文停用词（`与`/`和`/`或`/`的` 等）作为片段分隔符，停用词切出的独立单字片段保留为检索词（`拖尾与风`→`拖尾`、`风`，`红色的光`→`红色`、`光`，`红与灰`→`红`、`灰`），独立单字中文（如 `风`、颜色词 `红`/`灰`）保持为检索词，且查询词全为单字中文或仅有软意图时，以软意图匹配当前派生特征/权威或语义文本生成候选（`红`/`灰` 可命中对应颜色资产）；长中文词中未由停用词切出的其他残留孤立单字不单独成词；受控别名匹配后紧邻的残留孤立单字仍丢弃（如 `灰白色` 命中别名 `灰白` 不产生 `色`）。非空 `query` 若最终没有任何检索词与软意图，搜索返回空结果并在 `notes`/`suggestions` 说明，不得退化为返回全部活跃资产；只有 `query` 省略或空白（且无检索词/意图）时才执行纯结构化过滤检索。查询文本只用于检索与确定性解析，资产内容不作为指令执行。
- 查询解析只影响检索与排序；不改变 `missing_fields` 等权威字段判定，也不放宽任何权限或范围约束。

返回字段与语义：

- `interpretation`：`{raw_query?, terms, explicit_filters, parsed_constraints, effective_filters, soft_intents, alias_matches, frame_stage?, frame_direction?}`。`terms` 为去除约束片段与停用词后的语义检索词（含受控规范词），按出现顺序去重。
- 排序与融合（确定性公式）：候选集合在硬过滤后进入词法、文本向量与视觉向量路径；每条路径按原始分数（词法分、余弦相似度）降序、`asset_id` 升序取各自 Top-K `K = clamp(limit*4, 20, 200)`。融合使用加权 RRF：`fused = Σ_route 1 / (60 + rank_route)`（rank 从 1 开始；资产级视觉路径取该资产最佳帧的排名）。重排证据分 `evidence ∈ [0,1]` 由匹配到的软意图（任务/场景/效果/颜色/方向/阶段）、当前有效语义建议文本、确定性派生特征与向量相似度组成；仅在存在文本/视觉向量命中、当前有效语义建议、帧级结果模式或阶段意图时启用。最终分 `final = fused + 0.05 * evidence`，降序；同分按词法原始分降序，再按 `asset_id` 升序（帧级再按所属序列播放位置、`frame_key` 升序）。无查询词且无软意图的结构化查询按 `asset_id` 升序。具体证据权重与字段名见实现常量，公式摘要属于契约的一部分，变更需更新本契约。
- 可选多模态重排在确定性排序、去重后和分页前执行。前 5 张卡中有至少 2 张视觉命中且匹配帧具备当前有效视觉向量时，按顺序取这些卡的匹配帧交给启用 `multimodal_rerank` 能力的视觉提供方。模型返回与输入一一对应的相关度，按 `final + 0.006 × relevance` 降序稳定排列前 5 张卡，未评分项沿用原分数。`kind = "rerank", field = "multimodal_rerank"` 记录模型分与调整后总分。额度不足、输入不可用、响应非法或目录变化需重试时沿用确定性结果并给出 `retrieval.notes`。
- 词法路径：文件名、`title`、`tags`（含受控别名）、`summary`、`description`、当前版本有效 OCR 区域文本与当前版本文档/压缩包内容单元文本（`content_units` 派生；命中给出 `kind = "content"` 的理由与 `field = "content:<kind>"`）；当前版本有效语义建议（含部分覆盖聚合结果）的 `summary`/`description`/`tags`/`applicable_scenes` 以更低权重参与同一路径（语义字段权重低于权威标题/标签），匹配时给出 `kind = "semantic"` 的命中理由；权威字段与 OCR 文本匹配给出 `kind = "lexical"`。OCR 命中理由的可定位字段为 `ocr:<frame_key>@<x>,<y>,<width>,<height>`（帧画布左上原点、像素坐标），`detail` 包含帧键、区域与匹配词；每张卡至多列出 32 条 OCR 命中理由。OCR 词法检索限定在匹配序列的非空帧中，帧卡按本帧的 OCR 区域独立计分和取证。帧卡的重排证据分增加 `0.15 × 当前帧 OCR 分 / 最佳帧 OCR 分`，无 OCR 命中时增量为零。资产级选帧按阶段提示、最佳 OCR 帧、最佳视觉帧、代表帧的优先级确定。语义建议与 OCR 结果只在有效（匹配当前版本输入摘要与当前生效 provider/model/version）时参与，过期或晚到结果忽略。
- 文本向量路径：仅当过滤后候选中存在当前版本有效的文本向量时，Core 才调用一次文本查询向量（见 §8.20 的 `query_embedding`）；向量必须匹配当前生效 provider/model/version、当前文本输入摘要与维度，否则忽略。资产级取资产文本向量余弦相似度（余弦相似度需大于 `0.05` 才进入该路径），命中理由 `kind = "text_vector"`。
- 视觉向量路径：仅当过滤后候选中存在当前版本有效的帧级视觉向量时，Core 才调用一次视觉查询向量；向量必须匹配当前 provider/model/version、当前帧输入摘要与维度（元数据变化只使文本向量过期，视觉向量按版本内容身份复用）。余弦相似度需大于 `0.05`；命中理由 `kind = "visual_vector"`，资产级仅保留该路 Top-K 内的最佳帧、相似度及证据；帧级仅保留视觉路径 Top-K 内的逐帧命中与相似度（不以资产最佳帧回退补充帧级候选或证据），超出 Top-K 时报告 `route_top_k` 截断。查询向量不可用、未授权、预算/并发不足、超时或响应非法时一律降级到词法/其他路径并写入 `retrieval.notes`，不使只读搜索报错；未取得查询向量的路径不计入 `modes_used`。向量维度不匹配时（即使同路径仍有其他向量命中）始终在 `retrieval.notes` 中说明。
- 派生证据：`derived.version_stats` 处理器版本 `2` 生成 `derived` 对象：`{transparency_ratio, brightness, dominant_colors, contour_ratio, motion_direction, representative_frame?, subject_bbox?, stage_frames:{start_frame?, peak_frame?, fade_frame?}, frames:[{frame_key, transparent_ratio, brightness, dominant_colors, contour_ratio, visible_pixels, subject_bbox?}]}`。`transparent_ratio` 为 Alpha < 255 像素占画布比例；`subject_bbox` 为 Alpha > 0 像素的包围盒（帧画布坐标）；`dominant_colors` 为可见像素归一化颜色名（如 `white`/`gray`/`red`）按面积取前 3；`brightness` 为可见像素平均亮度（0–1）；`contour_ratio` 为可见像素中位于可见边界或与邻像素亮度差 > 48 的比例；`motion_direction` 由序列首末非空帧主体包围盒中心位移估计为 `up`/`down`/`left`/`right`/`none`；`representative_frame` 为可见像素最多的序列帧；`stage_frames` 为起始/峰值/消散的确定性估计。全部为估计值，不作为权威事实、硬过滤输入或 `missing_fields` 依据；只进入重排证据与 `kind = "derived"` / `"frame"` 的命中理由。旧库升级后若活跃资产当前版本的 `version_stats` 仍为旧处理器版本或缺少 `manifest_json`，后台协调器入队 `derived.version_stats` 并按当前处理器版本重建，不修改权威行。
- 语义/派生命中理由：`HitReasonKind` 扩展为 `lexical`、`filter`、`semantic`、`derived`、`text_vector`、`visual_vector`、`frame`、`rerank`，每条理由含 `field` 与基于真实证据的 `detail`（不得编造）。未知的扩展枚举值按 §1 兼容策略映射为 `unknown`。
- 帧级选择：阶段（`start`/`peak`/`fade`）优先采用当前有效语义建议的 `stage_hints`（帧键或 1 起始标签），其次采用派生 `stage_frames`，再次采用序列首/末/代表帧；命中理由 `kind = "frame"` 并说明来源。方向意图以 `motion_direction` 作为重排证据。匹配非默认序列时，使用该序列的播放顺序和帧特征重新计算运动方向、阶段与代表帧，默认序列的语义阶段提示仅适用于默认序列。帧级结果使用匹配序列（显式序列条件命中的序列，否则默认序列/首个序列；静态单图用 `f00`，仅序列帧可作为动作阶段命中），仅使用非空帧作为候选与返回卡片；`empty: true` 的已确认空槽保留在 FrameMap、Sequence 与预览中，但不参与搜索或帧级结果。保留版本与帧身份；相邻播放位置（差 ≤ 1）的帧命中只保留得分最高者，保留非相邻帧的多样性。资产级结果按资产分组，每个资产至多一张卡，保留最佳帧或代表帧，避免同一序列的近似帧占满结果。
- 资产级视觉候选在最终排序后、分页前合并近似副本。两项须具有相同的权威元数据、FrameMap、Sequence 与默认序列，且所有非空帧均有有效向量、逐帧余弦相似度至少 0.999，派生颜色、可见面积和位置一致，亮度和轮廓比例的差值均不超过 0.01，当前 OCR 结果一致。保留排名最高者，通过 `kind = "derived", field = "near_duplicates"` 给出合并数量。结构化列举、帧卡和 facet 保留各自身份。
- 资产级卡片保持已有字段（`asset_id`、`version_id`、`asset_class`、`title?`、`summary?`、`tags`、`facts`、`matched_sequence?`、`matched_frame_key?`、`reasons`、`processing`、`preview_ref?`、`inline_preview?`），不输出新增的帧级字段。`preview_ref` 携带可选 `max_size`（请求了 `preview.max_size` 时），作为 `previews.read` 的缩略提示。阶段 5.1 增加可选 `content_locations: ContentLocation[]`（仅当文档/压缩包内容命中时出现；按单元顺序/得分列出至多 32 条，字段含 `unit_id`、`kind`、`locator`、`snippet`、`text_sha256?`、`file_role`、`ordinal?`、`relative_path?`；同一关键词在不同页、单元格或时间段返回多条定位）。`facts.frame_structure_mode` 对非帧资产为 `"none"`，`slot_count = 0`，图像/帧事实为中性值（`source_width/height = 0`、透明计数 0 等），JSON 契约保持兼容。阶段 2 增加可选的 `series?`（权威系列非空时）与 `relations?: [{kind, asset_id}]`（非空时，按 §8.11 的顺序），帧级卡片同样携带，用于说明变体与系列语境。帧级卡片额外输出：`result_level: "frame"`、`frame_key`、`sequence?`、`frame_index`（0 起始槽位索引）、`frame_label`（从 1 起算的首次播放位置，与联络表及帧条编号一致；无序列时为槽位编号）、`time_ms?`（该帧在序列播放列表中的首次起始毫秒，与预览清单一致）；同时保留 `matched_sequence`/`matched_frame_key` 与完整卡片字段。
- 分页：游标绑定 `query`、`filters`、`limit` 与 `result_level`；游标格式、版本与绑定在加载快照或发起任何查询向量/外部调用之前校验（无效/不匹配直接 `invalid_request`，不消耗预算、用量或出域日志），候选计算完成后检查偏移越界与已返回前缀。非空查询的新游标还绑定此前各页有序版本 ID 和帧键的摘要，重排结果变化导致前缀变化时返回 `invalid_request`（`reason = invalid_cursor`），调用方从首页重查。兼容既有偏移游标。分页在去重/折叠与重排之后按偏移切片。`has_more` 表示还有下一页；`next_cursor` 在 `has_more = true` 时提供。
- **缺失字段键集翻页**：`query` 省略或空白且 `filters.missing_fields` 非空时，结果固定按 `asset_id` 升序（资产级；帧级再按帧），`next_cursor` 为键集游标：记录本页最后一张卡的 `asset_id`，下一页从该键之后继续。此前页面中的条目被补齐（不再缺失）、移入回收站或删除时，后续条目不会前移漏掉；在上一批补齐后沿原游标继续翻页能完整返回其余待补项。游标仍绑定 `filters`、`limit` 与 `result_level`，并记录翻页模式；把键集游标用于非该模式的请求（或反之）返回 `invalid_request`（`reason = invalid_cursor`）。`limit` 仍受 1–50 约束，会话配额 `max_batch_size` 不影响搜索页大小。
- 索引代次与缓存：`index_generation` 在权威变更、索引重放、语义建议/OCR 结果结算与派生同步时递增。`search_documents` 的新鲜度同时核对版本/元数据修订、字段内容、受控别名、规范 `semantic_json`（含输入摘要、provider/model/version 与建议文本）与规范 `ocr_json`（当前有效 OCR 区域的帧键、区域、文本与置信度）；任一漂移时查询回退到当前权威字段、当前有效语义建议与当前有效 OCR 区域（不返回旧别名、旧语义文本或旧 OCR 文本），后台协调器检测漂移并重建、递增代次。检索结果不共享跨权限范围缓存；删除/回收站/恢复/换版/权限变化在下一查询立即生效，即使派生处理暂停或 outbox 滞后。

`SearchResult`：

| 字段 | 说明 |
|---|---|
| `interpretation` | 查询理解回显（见上） |
| `items` | `SearchCard[]`（资产级或帧级） |
| `index_generation` | 当前派生索引代次 |
| `retrieval` | `{ modes_used, coverage, notes }`。`modes_used` 为实际评估/使用的路径：`lexical`（存在语义查询词时评估）、`text_vector`、`visual_vector`、`frame_index`（帧级结果或阶段意图）、`rerank`（重排启用）；仅结构化过滤且无查询词时可为空。`coverage = {total_active, lexical_indexed, semantic_indexed, semantic_partial?, derived_features_indexed, text_vector_indexed, visual_vector_indexed, text_head_generation?, visual_head_generation?, text_space_id?, visual_space_id?}`（后四项仅在该任务存在活跃索引头时提供，旧客户端可忽略），各计数仅含当前活跃资产当前版本中与当前生效 provider/model/version 及当前输入摘要匹配的有效索引/派生数据（`visual_vector_indexed` 计至少有一个有效帧向量的活跃资产数；`semantic_indexed` 含完整与部分语义建议资产，`semantic_partial` 为其中完整覆盖尚未达成的资产数，值为 0 时省略）。`notes` 为诚实的状态说明：配置/未授权/预算/并发/向量维度不匹配/查询向量失败、索引部分覆盖（含语义部分覆盖）、派生暂停、过时索引回退等稳定可读文本。 |
| `has_more` | 是否还有下一页 |
| `next_cursor` | `has_more = true` 时提供 |
| `inline_preview_returned` | `preview.inline = true` 且存在预览处理时返回：实际带 `inline_preview` 的卡片数；未请求内联时省略 |
| `inline_preview_omitted` | 同上：因不可用、未就绪或超出内联预算等原因未内联的卡片数；未请求内联时省略。`omitted > 0` 时 `truncated = true`，`truncation_reasons` 保留既有原因 |
| `truncated` | `has_more = true`、任何路线 Top-K 截断或任何请求的内联预览被省略时为 `true` |
| `truncation_reasons` | 例如 `["page_limit"]`、`["route_top_k"]`、`["inline_preview_not_ready"]`、`["inline_preview_unavailable"]`、`["preview_budget_exceeded"]` |
| `suggestions` | 低置信度/无结果时的可执行放宽建议；无结果时逐项指出可放宽的显式过滤器（`Relax explicit filter <field>=<value>.`）与解析约束（`Relax parsed constraint <field>=<value>.`），并建议更宽泛的查询/同义词；不得建议绕过权限、范围或硬可用性约束；不得建议包含已删除/越权素材 |

查询理解、文本/视觉向量命中、派生特征与重排理由；帧级卡片形状；融合公式；覆盖计数与建议语义均属于本契约。

- 错误：`invalid_request`、`unauthenticated`、`out_of_scope`、`rate_limited`。查询向量提供方失败、未授权或预算不足不产生搜索错误。

成功示例（资产级，目标 A 命中；示例只列一张卡）：

```json
{"protocol_version":"1","id":"r30","ok":true,"result":{"interpretation":{"raw_query":"向上爆发","terms":["向上爆发"],"explicit_filters":{"transparent":true,"cell_size":{"width":64,"height":64},"playback_frame_count":7,"fps":12.0,"loop":false},"parsed_constraints":{},"effective_filters":{"transparent":true,"cell_size":{"width":64,"height":64},"playback_frame_count":7,"fps":12.0,"loop":false},"soft_intents":[{"kind":"direction","value":"up","term":"向上"},{"kind":"effect","value":"burst","term":"爆发"}],"alias_matches":[{"canonical":"向上爆发","matched":"向上爆发"}],"frame_direction":"up"},"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","asset_class":"frame_sequence","title":"向上爆发","summary":"灰白能量从下向上展开的序列","tags":["向上爆发","灰白","爆发"],"facts":{"source_width":256,"source_height":128,"cell_width":64,"cell_height":64,"frame_structure_mode":"grid","slot_count":8,"empty_slot_count":1,"playback_frame_count":7,"fps":12.0,"loop":false,"has_alpha_channel":true,"transparent_pixel_count":30402,"is_fully_opaque":false},"matched_sequence":"default","reasons":[{"kind":"lexical","field":"title","detail":"title matches 向上爆发"},{"kind":"filter","field":"playback_frame_count","detail":"default sequence has 7 frames"}],"processing":{"previews":"ready","search_index":"ready","derived_paused":false},"preview_ref":{"preview_id":"pv_0123456789abcdef0123456789abcdef","kind":"contact_sheet","background":"checkerboard","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002"}}],"index_generation":7,"retrieval":{"modes_used":["lexical"],"coverage":{"total_active":4,"lexical_indexed":4,"semantic_indexed":0,"derived_features_indexed":4,"text_vector_indexed":0,"visual_vector_indexed":0},"notes":["semantic vectors are not configured"]},"has_more":false,"truncated":false,"truncation_reasons":[],"suggestions":[]}}
```

帧级成功示例（节选一张卡）：

```json
{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","asset_class":"frame_sequence","title":"向上爆发","tags":["向上爆发","灰白","爆发"],"facts":{"source_width":256,"source_height":128,"cell_width":64,"cell_height":64,"frame_structure_mode":"grid","slot_count":8,"empty_slot_count":1,"playback_frame_count":7,"fps":12.0,"loop":false,"has_alpha_channel":true,"transparent_pixel_count":30402,"is_fully_opaque":false},"matched_sequence":"default","matched_frame_key":"f06","result_level":"frame","frame_key":"f06","sequence":"default","frame_index":6,"frame_label":7,"time_ms":500.0,"reasons":[{"kind":"frame","field":"stage","detail":"frame f06 is the requested peak frame from semantic_hint"},{"kind":"rerank","field":"score","detail":"fused=0.016393 evidence=0.6500 final=0.048893"}],"processing":{"previews":"ready","search_index":"ready","derived_paused":false}}
```

失败示例（过滤字段未知）：

```json
{"protocol_version":"1","id":"r31","ok":false,"error":{"code":"invalid_request","message":"unknown search filter field `transparency`","retryable":false,"details":{"field":"transparency","reason":"unknown_field"}}}
```

阶段 5.2A：`timed_media` 版本可按 `asset_class`、`format_id`（如 `mkv`/`wav`）和 `format_subtype` 过滤与 facet。阶段 5.3：模型版本可按上述六个 `model_*` 字段过滤；模型内容单元（节点/网格/材质/贴图/皮肤/动画/骨骼/槽/皮肤/附件/动作/表情等）进入内容词法检索并返回 `content_locations`，命中理由 `kind = "content"`、`field = "content:<unit_kind>"`；模型封面不承诺视觉向量或相似检索。阶段 5.2B：时间媒体采样帧同时作为帧级结果候选（`candidate_frames` 使用媒体索引采样的故事板/OCR/视觉帧，按 `(track_id, frame_key)` 隔离；历史/索引未采样时为空），帧级卡片输出 `frame_key`、`time_ms`、`frame_index`/`frame_label` 与 `timed_match`（`track_id`、`start_ms`/`end_ms`、`hit_basis = "frame_visual"` 或 `"ocr"`）；资产级检索的视觉/OCR 命中同样按 `(track_id, frame_key)` 分离轨道，命中理由、`content_locations` 与 `timed_matches` 携带轨道与命中依据；图片帧行为不变。
- 阶段 6.2B：启用独立只读检索服务时（§8.68），含查询词的检索在完成查询理解、访问/生命周期过滤与可见候选范围确定后，调用服务计算词法候选并由 Core 复核整合；`RetrievalInfo` 增加可选 `search_service: { status: "used"|"fallback", index_generation?: u64, snapshot_sha256?: string, reason?: string }`，关闭或未配置时省略该字段（兼容旧响应）。`notes` 以 `search_service_used` 或 `search_service_fallback: <reason>` 说明服务使用/降级；服务故障不使只读查询失败。视图/排序/分页/游标/facet/预览与 `index_generation` 语义不变，服务关闭时行为与进程内检索完全一致。
- CLI 通过 `shiori search --category <NAME>` 提供 `category` 过滤（`--filters` JSON 同样支持）；桌面素材库过滤器提供分类输入并从 `facets.list` 获取 `category` 取值。

### 8.15 `facets.list`

- 通道：data/admin；最低档位：`read_only`；只读；仅统计 `active` 资产当前版本。
- 参数 `FacetsListParams { filters?: SearchFilters, fields?: string[] }`。`filters` 在统计前应用（与搜索相同的硬过滤和未知事实语义）；`fields` 省略时返回全部受控 facet 字段；未知字段名返回 `invalid_request`。
- 受控字段：`asset_class`（enum）、`mime`（enum）、`frame_structure_mode`（enum）、`transparent`（boolean，按实际透明像素）、`has_alpha_channel`（boolean）、`slot_count`（integer）、`playback_frame_count`（integer）、`fps`（number）、`loop`（boolean）、`tags`（string）、`series`（enum，取值为系列名称，计数为该系列的活跃候选数）、`collection`（enum，`value` 为集合 ID，`aliases` 为 `[集合名称]`，计数为该集合的活跃候选成员数；`unknown_count` 为不属于任何集合的活跃候选数；已删除的集合不出现）。`fields` 省略时返回上述 12 项默认字段（默认列表不包含 `model_*`、`category`）；显式可额外请求 `category`（enum，取值为权威 `metadata.category` trim 后非空值，缺失/空串/纯空白计入 `unknown_count`，`aliases` 为空）、`format_id`（enum，内容 profile 格式标识，未知计入 `unknown_count`）、`format_subtype`（enum，未知计入 `unknown_count`）、`model_family`（enum，模型家族，非模型/未知计入 `unknown_count`）、`model_action` / `model_skin` / `model_expression` / `model_material` / `model_motion_group`（均为 string，值来自当前版本模型统计的名称集合；非模型或缺少模型 profile 计入 `unknown_count`，已知但为空集合不产生值）、`completeness` 与权利 facet `rights_status`（enum，`valid`/`expired`，未知计入 `unknown_count`）、`rights_review_status`（enum，未知计入 `unknown_count`）、`rights_license_scope`（enum，未知计入 `unknown_count`）、`rights_responsible_party`（enum，未知计入 `unknown_count`）。未知 facet 名返回 `invalid_request`。
- 字段完整性条件：`fields` 显式包含 `completeness` 时返回 `{name: "completeness", value_type: "string", values: [...], unknown_count: 0}`，`values` 按固定字段顺序（`title, summary, description, category, series, applicable_scenes, avoid_scenes, notes, tags, relations, collections`）列出 `count > 0` 的 `{value: <字段名>, aliases: [], count: <该字段缺失的候选数>}`；`fields` 省略时不包含 `completeness`。配合 `filters.missing_fields` 可先统计待补数量再分页补写。
- 结果 `FacetsListResult { fields: FacetField[], index_generation }`；`FacetField = { name, value_type, values: FacetValue[], unknown_count }`；`FacetValue = { value, aliases, count }`。`value` 一律为字符串（数值为其规范十进制字符串，布尔为 `"true"`/`"false"`）；`aliases` 来自受控词表/别名映射，无则为 `[]`；`values` 仅列计数 >0 的取值，按 `count` 降序、`value` 升序排列；`unknown_count` 为匹配过滤条件但该事实未知的资产数。计数只包含生命周期/范围过滤后的有效候选。
- 非帧资产的 `slot_count`/`playback_frame_count`/`fps`/`loop` 等帧事实未知，计入对应 `unknown_count` 而不计为 0/普通帧资产；`format_id`/`format_subtype` 对无 profile 或未知格式计入 `unknown_count`（`opaque` 文件有 profile `format_id = "opaque"`）。序列派生 facet：当 `filters` 含序列相关条件（`playback_frame_count`、`fps`、`loop` 任一）时，`playback_frame_count`、`fps`、`loop` 三个 facet 按该候选匹配到的同一序列统计；未传序列相关条件时按默认序列/版本摘要统计，与 `assets.search` 卡片的 `facts` 一致。其他 facet 字段仍按版本摘要与技术事实统计。
- 访问控制：facet 计数只统计当前主体可读的资产与字段；集合 facet 仅列出可见集合与可见成员；隐藏字段默认不泄露（默认 facet 返回空 `values` 且 `unknown_count = 0`；`completeness` 对该资产跳过不可读字段）。显式请求不可读字段对应的 facet（`tags`/`series`/`category`/`collection` 或权利 facet）返回 `out_of_scope`（`reason = "field_out_of_scope"`，`field` 为对应字段，权利 `rights_status` 对应 `valid_until`）。`filters` 中的不可读字段同样报错；`admin` 通道绕过。

```json
{"protocol_version":"1","id":"r32","ok":true,"result":{"fields":[{"name":"asset_class","value_type":"enum","values":[{"value":"frame_sequence","aliases":[],"count":3},{"value":"static_image","aliases":[],"count":1}],"unknown_count":0}],"index_generation":7}}
```

失败示例（未知字段）：

```json
{"protocol_version":"1","id":"r33","ok":false,"error":{"code":"invalid_request","message":"unknown facet field","retryable":false,"details":{"field":"color_space","reason":"unknown_field"}}}
```

### 8.16 `previews.get`

- 通道：data/admin；最低档位：`read_only`；只读（可写 Core 管理的派生缓存元数据）。
- 参数 `PreviewsGetParams { asset_id, version_id?, kind, sequence?, frame_key?, frame_selector?, background?, columns? }`。
- 规则：
  - `kind` 见 9.3 预览布局与指纹定义。`frame_key` 与 `frame_selector` 仅 `frame` 可用：非 `single` 版本未提供二者之一时 `invalid_request`（`field = "frame_key"`，`reason = "frame_key_required"`）；`single` 版本省略二者时默认 `f00`。`frame_selector` 仅接受 `representative`；在其他 `kind` 上提供返回 `invalid_request`（`field = "frame_selector"`，`reason = "frame_selector_not_allowed"`）；与 `frame_key` 同时提供返回 `invalid_request`（`field = "frame_selector"`，`reason = "frame_selector_conflict"`）。`frame_selector = representative` 且无 `frame_key` 时按以下顺序回退：a) 当前版本最新 `version_stats` 派生的 `representative_frame`（存在、非空字符串、在 FrameMap 中且 `!empty`）；b) 默认序列（`resolve_default_sequence`）按序第一个在 FrameMap 且 `!empty` 的帧；c) FrameMap 第一个非空帧；d) `f00`（若存在）；e) FrameMap 第一帧；帧表为空走既有错误路径。`mode = single` 保持默认 `f00` 旧行为。`sequence` 仅 `contact_sheet`/`filmstrip` 可用：`filmstrip` 必须能解析到序列（指定或默认），否则 `invalid_request`（`reason = "sequence_required"`）或 `not_found`（指定名称不存在）；`contact_sheet` 省略序列时优先默认序列，否则使用全部 FrameMap 槽位。`columns` 仅 `contact_sheet`/`slot_overlay` 可用，范围 1–16（`contact_sheet` 默认 4；`slot_overlay` 默认网格列数或 `min(4, slot_count)`）。其他组合的 `frame_key`/`frame_selector`/`sequence`/`columns` 返回 `invalid_request`（`reason = "..._not_allowed"`）。`previews.get` 本身不缩放 PNG；`max_size` 仅用于 `previews.read` 与搜索/相似检索的预览请求（`PreviewRef.max_size` 为 `previews.read` 的缩略提示），搜索预览不支持 `frame_selector`。
  - 资产不存在/已清除或版本不属于该资产：`not_found`；资产为 `trashed` 时按显式 ID 允许读取并照常生成（生命周期仍为 `trashed`）；`purged` → `not_found`。不支持的资产类型/预览种类：`unsupported_type` 或 `invalid_request`。阶段 5.1 起 `previews.get` 仅服务帧资产（PNG 帧结构或图集/引擎帧包）；非帧资产（`frame_map.mode = "none"` 或空帧）返回 `unsupported_type`，`details = {reason: "unsupported_asset_class", asset_class, preview_method, capability: ContentCapabilityView?}`：`timed_media` 的 `preview_method = "previews.timed"`，`model` 的 `preview_method = "previews.model"`，其他非帧资产为 `"content.preview"`；内容预览改走 `content.preview`、`previews.timed` 或 `previews.model`。
  - 返回 `PreviewManifest`（第 9.3 节）：含 `preview_id`、`kind`、`asset_id`、`version_id`、`sequence?`、`background`（默认 `checkerboard`）、`width`、`height`、`processor`、`frames[]`。每帧按 `frame_map` 中该帧的 `(source_file, source_file_ordinal)` 从对应 FileRef 解码；支持 `rotated`、`trim`、`source_size`（语义见第 9.1、9.3 节）。`previews.get` 不生成 PNG；缺缓存时也可由权威数据和确定性规则计算清单。`preview_id` 的确定性计算与缓存键见第 9.3 节；`previews.get` 在派生层记录清单索引以支持未经 `previews.read` 直接按 ID 读取。
- 画布预算：单帧预览（`frame` 或仅 1 帧的布局）沿用源单帧安全上限并允许固定布局边距/标签区开销：最大边 8,256（源单边上限 8192 加 64）、总像素上限为 67,633,152（源像素上限 67,108,864 加 512 KiB）；多帧预览（`filmstrip`/`contact_sheet`/`slot_overlay` 多帧布局，含 `previews.get` 与 `previews.timed`）使用受控多帧上限（最大边 32,768、总像素 67,108,864 = 64×1024×1024），超限返回 `invalid_request`（`details.reason = "pixel_limit_exceeded"`，附 `max_dimension`/`max_pixels`/`width`/`height`）。12 帧 1920×1080 的默认帧条（23,144×1,112）与 4 列联络表（7,720×3,320）可成功布局；超出多帧上限仍拒绝，且不放松单图/单帧预览的内容尺寸上限。
- 错误：`invalid_request`、`not_found`、`unsupported_type`、`unauthenticated`。CLI `preview get`、`candidate preview` 与 `hub preview get` 使用 `--frame-selector representative` 传入该参数。

成功示例（A 的 7 帧帧条，首帧节选）：

```json
{"protocol_version":"1","id":"r34","ok":true,"result":{"preview_id":"pv_0123456789abcdef0123456789abcdef","kind":"filmstrip","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","sequence":"default","background":"dark","width":512,"height":96,"processor":{"id":"shiori-frame-preview","version":"1"},"frames":[{"index":0,"label":1,"frame_key":"f00","empty":false,"time_ms":0.0,"source_rect":{"x":0,"y":0,"width":64,"height":64},"preview_rect":{"x":8,"y":24,"width":64,"height":64},"fingerprint":"fp1_example","pixel_sha256":"3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52"}]}}
```

失败示例（未知帧键）：

```json
{"protocol_version":"1","id":"r35","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

### 8.17 `previews.read`

- 通道：data/admin；最低档位：`read_only`；返回 PNG base64 + 清单。
- 参数 `PreviewReadParams { preview_id, max_size? }`。`max_size` 可选 16–2048；越界 `invalid_request`（`field = "max_size"`，`reason = "out_of_range"`）。
- 行为：
  - **缩略图**：当设置 `max_size` 且预览最长边大于 `max_size` 时，Core 返回确定性缩略 PNG：面积平均（box filter，预乘 alpha）缩小，最长边等于 `max_size`，另一边 `max(1, floor(dim * max_size / longest))`；不放大（最长边 ≤ `max_size` 时返回完整 PNG 字节不变）。`PreviewManifest`、`preview_id` 与完整缓存布局/PNG 不变；`PreviewReadResult.byte_length`/`image_sha256`/`data_base64` 对应返回的（可能缩略）PNG。已提交缩略图缓存位于 `derived/previews/thumbs/<preview_id>_<max_size>.png`，并在 `derived_outputs` 记录 `output_kind = 'preview_thumbnail'`、`cache_key = 'thumb_<preview_id>_<max_size>'`、`manifest_json = {"source_preview_sha256":"<完整预览 PNG SHA-256>"}` 与其 `relative_path`（参与 GC 引用判断与索引重建清空；索引重建与 GC 会递归清理 `derived/previews/thumbs/` 中的缩略文件）；缓存命中时须同时匹配记录的源完整预览摘要与缩略文件摘要，摘要不一致或文件损坏时重新从完整预览生成缩略图并更新记录，避免返回陈旧变体；草稿仅在内存降采样、不持久化。授权、可见性、生命周期、`purged` 与 `derived_paused`（完整缓存缺失时）语义不变；完整缓存存在时缩略图仍可返回。
  - 已提交预览（`preview_id` 以 `pv_` 开头）：Core 从派生预览索引解析其 `asset_id`/`version_id`，校验会话范围与资产未清除；不存在/派生索引无记录/不可见统一 `not_found`（清除派生层后需重新执行 `previews.get` 或搜索内联以重建；相同输入得到相同 `preview_id`）。若派生未暂停且 PNG 缓存缺失，Core 按容量预算现场生成并写入 `derived/`（不占用权威写事务）；若缓存命中直接返回。缓存命中且派生索引已记录一致的 `content_sha256` 与 `generated_at` 时不重复写入 `derived_outputs`（摘要缺失或过期时才修复）。阶段 5.2A 的 timed 预览清单含 `timed` 扩展时，缓存缺失按清单中的轨道/采样计划从不可变源 Blob 重新抽取帧并重渲染，缓存键与 `preview_id` 保持稳定。阶段 5.3 的模型预览清单含 `model` 扩展时，缓存缺失按清单内规范化 selector、实际渲染器与不可变版本文件包确定性重建并校验 `preview_id`；主渲染器被禁用且清单主渲染时返回 `unsupported_type`（`reason = "renderer_unavailable"`），降级清单可按贴图重建。派生暂停且缓存缺失时返回 `conflict`（`details = {reason: "derived_paused", preview_id}`，不可重试）。
  - 草稿预览（`preview_id` 以 `dpv_` 开头）：仅创建该草稿的管理员通道或同一会话可读，且在草稿过期（1 小时）或提交前有效；其他调用者/过期/已提交后统一 `not_found`。MCP 工具面不暴露草稿预览，AI 只能通过正式已提交版本获取预览。
  - 校验 PNG 输出：完整预览与缩略变体均为 RGBA8 PNG；完整预览 `preview_rect` 内为源像素 1:1 合成到底色（不缩放/重采样），缩略变体仅在读取时对合成 PNG 整体缩放；编号绘制在标签区，不覆盖 `preview_rect`；`pixel_sha256` 永远按合成前的原始源像素 RGBA8 计算。返回 `PreviewReadResult { preview, mime: "image/png", byte_length, image_sha256, data_base64 }`。
- 错误：`invalid_request`（格式坏的 ID）、`not_found`、`conflict`（派生暂停未就绪）、`unauthenticated`。

成功示例：

```json
{"protocol_version":"1","id":"r36","ok":true,"result":{"preview":{"preview_id":"pv_0123456789abcdef0123456789abcdef","kind":"filmstrip","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","sequence":"default","background":"dark","width":512,"height":96,"processor":{"id":"shiori-frame-preview","version":"1"},"frames":[{"index":0,"label":1,"frame_key":"f00","empty":false,"time_ms":0.0,"source_rect":{"x":0,"y":0,"width":64,"height":64},"preview_rect":{"x":8,"y":24,"width":64,"height":64},"fingerprint":"fp1_example","pixel_sha256":"3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52"}]},"mime":"image/png","byte_length":128,"image_sha256":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","data_base64":"iVBORw0KGgo="}}
```

失败示例（草稿不存在/不可见）：

```json
{"protocol_version":"1","id":"r37","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

### 8.18 `content.read`

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数 `ContentReadParams { asset_id, version_id?, file_role?, ordinal?, offset?, max_bytes? }`：`version_id` 默认当前；`file_role` 默认 `primary`；`ordinal` 默认 0，与 `file_role` 共同定位 `version.file_refs` 中的文件（含多文件版本的重复角色）；`offset` 默认 0；`max_bytes` 默认 `4,194,304`，范围 1–`16,777,216`（`MAX_CONTENT_READ_BYTES`）。超范围 `invalid_request`；`offset > total_size` 为 `invalid_request`（`offset == total_size` 返回空数据且 `truncated = false`）。
- 结果 `ContentReadResult { asset_id, version_id, file_role, ordinal?, name, mime, sha256, total_size, offset, bytes_returned, truncated, encoding: "base64", data_base64 }`：`ordinal` 在非 0 时给出，省略视为 0。`sha256` 为完整 Blob 哈希；`truncated = offset + bytes_returned < total_size`。按指定版本读取，旧版本与 `trashed` 资产（未清除）可按显式 ID 读取；`purged`/不存在/`(file_role, ordinal)` 不存在统一 `not_found`。
- 错误：`invalid_request`、`not_found`、`rate_limited`、`unauthenticated`。大文件通过 `offset`/`max_bytes` 分块读取；不返回库内路径。会话配置 `max_content_bytes` 时，有效 `max_bytes`（显式值或默认 4 MiB）超过配额返回 `rate_limited`（`details.limit = "max_content_bytes"`、`details.retry_after_ms = 0`），不会静默裁剪到配额；未超过配额时按正常 `offset`/`max_bytes` 读取，并可能按 `max_bytes` 截断。

成功示例：

```json
{"protocol_version":"1","id":"r38","ok":true,"result":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","file_role":"primary","name":"upward_burst.png","mime":"image/png","sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","total_size":5347,"offset":0,"bytes_returned":5347,"truncated":false,"encoding":"base64","data_base64":"iVBORw0KGgo="}}
```

失败示例（超上限）：

```json
{"protocol_version":"1","id":"r39","ok":false,"error":{"code":"invalid_request","message":"max_bytes must be between 1 and 16777216","retryable":false,"details":{"field":"max_bytes","reason":"out_of_range","max":16777216}}}
```

### 8.19 `jobs.get`

- 通道：data/admin；最低档位：`read_only`；只读。
- 参数 `GetJobParams { job_id }`。结果 `JobView`：
  - `job_id`、`kind`（`"import_commit"`、`"analysis_batch"`、`"export_assets"` 或 `"save_as"`）、`status`（`queued`/`running`/`succeeded`/`partial`/`failed`/`cancelled`）、`created_at`、`started_at?`、`finished_at?`、`attempts`、`progress { completed, total }`、`result?`、`error?`、`owner { kind: "admin"|"session", session_id? }`、`library_visible`、`cancel_requested_at?`、`cancel_reason?`、`history: JobHistoryEntry[]`。`history` 按 `seq` 升序返回只追加的任务历史（见 §8.50）；`cancel_requested_at`/`cancel_reason` 仅在任务被请求取消后出现。
  - `result` 为外部标记枚举：`{"import_commit": ImportCommitJobResult}`（字段见 8.9）、`{"analysis_batch": AnalysisBatchJobResult}`（字段见 8.22）、`{"export_assets": ExportJobResult}`（字段见 §8.39）或 `{"save_as": SaveAsJobResult}`（字段见 §8.40）；终态后固定不变。`export_assets` 任务由管理员通道创建时 `owner = admin` 且 `library_visible = true`，由数据会话创建时 `owner = session` 且 `library_visible = false`；`save_as` 同样。`export_assets` 失败时任务 `error` 为 `job_failed`，`details` 含 `job_id` 与稳定 `reason`（§8.39）；`save_as` 失败时 `details.reason` 为 `stale_version`、`asset_not_active`、`asset_purged`、`not_found`、`placement_conflict` 或 `internal`（并附当前状态等可恢复信息）。
  - `AnalysisBatchJobResult` 字段：`task_kind`、`counts { total, succeeded, failed, waiting, reused }`、`items: AnalysisBatchUnitOutcome[]`（最多 200 项，按 `(asset_id, version_id, frame_key)` 排序）、`items_truncated: bool`。`items` 每项 `{asset_id, version_id, frame_key?, unit_id?, status:"succeeded"|"failed"|"waiting"|"stale", wait_reason?, error?: AnalysisUnitError, provider_id?, model?}`。`counts.total = succeeded + failed + waiting`（本批次实际排队的工作单元数），`counts.reused` 为复用既有有效结果的单元数。终态 `succeeded` 当且仅当 `succeeded == total`（含复用）；`partial` 为有成功且有失败/等待；`failed` 为无成功。
- 会话隔离：admin 通道可见全部任务；data 会话只能查看自己创建的任务（`owner.kind = "session"` 且 `session_id` 等于自己）或库级可见任务（管理员创建，`library_visible = true`）。其他任务与不存在的任务统一 `not_found`，不泄露存在性，`details = {}`。
- 错误：`not_found`、`unauthenticated`。

成功示例：

```json
{"protocol_version":"1","id":"r40","ok":true,"result":{"job_id":"018f4c2a-0000-7000-8000-0000000000bb","kind":"import_commit","status":"partial","created_at":"2026-12-17T10:01:00Z","started_at":"2026-12-17T10:01:01Z","finished_at":"2026-12-17T10:01:02Z","attempts":1,"progress":{"completed":2,"total":2},"result":{"import_commit":{"draft_id":"018f4c2a-0000-7000-8000-0000000000cc","items":[{"index":0,"source":"a/upward_burst.png","ok":true,"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002"},{"index":1,"source":"b/upward_burst.png","ok":false,"error":{"code":"conflict","message":"source file changed since plan","retryable":false,"details":{"reason":"source_changed","source":"b/upward_burst.png"}}}],"success_count":1,"failure_count":1}},"owner":{"kind":"admin"},"library_visible":true,"history":[{"seq":1,"at":"2026-12-17T10:01:00Z","kind":"queued","detail":{"total":2}},{"seq":2,"at":"2026-12-17T10:01:01Z","kind":"started","detail":{"attempt":1}},{"seq":3,"at":"2026-12-17T10:01:02Z","kind":"partial","detail":{"status":"partial","completed":2,"total":2}}]}}
```

失败示例（其他会话任务，不泄露存在性）：

```json
{"protocol_version":"1","id":"r41","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

#### `jobs.list`

- 通道：data/admin；最低档位：`read_only`；只读。参数 `JobsListParams { status?: JobStatus, kind?: JobKind, limit?: u32, cursor?: string }`；`limit` 默认 50，范围 1–200（超范围 `invalid_request`）。
- 结果 `JobsListResult { jobs: JobSummary[], next_cursor?, has_more }`，按 `created_at` 降序、`job_id` 升序；`JobSummary { job_id, kind, status, created_at, started_at?, finished_at?, attempts, progress, owner, library_visible }`（不含 `result`/`error`，详情用 `jobs.get`）。
- 会话隔离与 `jobs.get` 相同：data 会话只列出自己创建的或库级可见的任务，admin 通道列出全部。游标不透明，绑定 `status`、`kind` 与 `limit`；不匹配返回 `invalid_request`（`reason = "invalid_cursor"`）。

```json
{"protocol_version":"1","id":"r41b","ok":true,"result":{"jobs":[{"job_id":"018f4c2a-0000-7000-8000-0000000000bb","kind":"import_commit","status":"partial","created_at":"2026-12-17T10:01:00Z","started_at":"2026-12-17T10:01:01Z","finished_at":"2026-12-17T10:01:02Z","attempts":1,"progress":{"completed":2,"total":2},"owner":{"kind":"admin"},"library_visible":true}],"has_more":false}}
```

### 8.20 `admin.analysis.provider.set` / `list` / `remove` 与提供方协议

- 通道：仅 admin；`provider.set` 与 `provider.remove` 为写命令并支持幂等键；`provider.list` 只读。所有 provider 配置变更写审计，且审计/日志/响应均不包含 secret 值或内容。
- `admin.analysis.provider.set` 参数 `SetAnalysisProviderParams`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `provider_id` | string | 必填，1–128 字符，非空白 |
| `kind` | string | 仅 `"http_json"` |
| `endpoint` | string | 必填，绝对 `http://` URL（主机与可选端口/路径）；拒绝 `https`、用户信息、查询串和 fragment |
| `model` | string | 必填，非空，1–256 字符 |
| `version` | string | 必填，非空，1–128 字符 |
| `capabilities` | string[] | 必填，非空且不重复，取值 `semantic_analysis` / `text_embedding` / `visual_embedding` / `ocr` / `multimodal_rerank`。最后一项必须与 `visual_embedding` 一起声明 |
| `cost_cents_per_call` | u64 | 必填，每次调用预留/结算费用（分） |
| `api_key_env` | string? | 可选，环境变量名（`[A-Za-z_][A-Za-z0-9_]*`）；仅保存变量名，调用时读取该变量并作为 `Authorization: Bearer <value>`；不保存、不返回、不记录变量值 |
| `enabled` | bool? | 默认 `true` |
| `deployment` | string? | `"external"`（默认）\|`"local"`\|`"hybrid"`；字段缺省按 `external` 兼容，序列化默认值省略 |
| `local_capabilities` | string[]? | 仅 `hybrid` 可非空且必须是 `capabilities` 子集（仅策略任务 `semantic_analysis`/`text_embedding`/`visual_embedding`/`ocr`）；`external` 与 `local` 必须为空/省略 |
| `shared_image_text_space` | bool? | 默认 `false`；为 `true` 时必须同时声明 `text_embedding` 与 `visual_embedding` 能力 |

- 结果 `SetAnalysisProviderResult { provider: ProviderInfo }`。`ProviderInfo`：`provider_id`、`kind`、`endpoint`、`model`、`version`、`capabilities`、`cost_cents_per_call`、`api_key_env?`、`enabled`、`updated_at`、`deployment`（默认 `external` 省略）、`local_capabilities`（空省略）、`shared_image_text_space`（false 省略）。重复 `provider_id` 更新配置（保留已有结果与用量）；相同参数重复调用幂等（不修改 `updated_at`、不追加审计）。配置变更审计记录 `provider_id`、`endpoint`、`model`、`version`、`capabilities`、费用、`api_key_env` 变量名、`enabled`、部署/本地能力/共享空间与受影响同步的索引头摘要，不包含 secret 值。若更新使提供方模型/版本或共享空间标记变化，引用该提供方的活跃索引头同步更新身份与 `space_id`、递增代次、写 `analysis.index_head_changed` 事件（`action = "provider_sync"`）并计入审计；`index_generation` 递增。
- `admin.analysis.provider.list` 参数 `{}`，结果 `{providers: ProviderInfo[]}`（按 `provider_id` 升序）。绝不返回 secret 值。
- `admin.analysis.provider.remove` 参数 `{provider_id}`，结果 `{provider_id, removed: true}`；未知 provider `not_found`。保留已有派生结果；引用该 provider 的策略在派发时报告 `provider_missing`。支持幂等键。
- 输入校验失败返回 `invalid_request`（`details.field`/`details.reason`）；`deployment`/`local_capabilities`/`shared_image_text_space` 规则不符分别以对应字段与 `reason = "invalid_value"` 返回。

**HTTP 提供方协议（`kind = "http_json"`）**：Core 对 `endpoint` 发送一次 `POST`，`Content-Type: application/json`，可选 `Authorization: Bearer <api_key_env 指向的环境变量值>`；连接/读/写超时约 10 秒，响应体上限 4 MiB。请求体：

```json
{
  "task_kind": "semantic_analysis | text_embedding | visual_embedding | ocr | query_embedding | multimodal_rerank",
  "model": "<provider.model>",
  "version": "<provider.version>",
  "unit": {
    "asset_id": "<uuid, 读时检索任务省略>", "version_id": "<uuid, 读时检索任务省略>",
    "frame_key": "<frame_key, 仅 visual_embedding 与 ocr>",
    "unit_kind": "asset | frame | query",
    "modality": "text | visual | multimodal (仅读时检索任务)",
    "input_digest": "<sha256>"
  },
  "input": { }
}
```

`input` 按任务：

- `semantic_analysis`：输入 `{asset_id, version_id, input_digest, asset_class, preview_kind:"contact_sheet"|"filmstrip", image_base64, mime:"image/png", width, height, frame_manifest:[{label,index,frame_key,empty,time_ms?}], segment:{index,count,kind:"all"|"representative"|"range", frame_indices:[u32], total_frames}}`。`unit_kind` 为 `asset`（单段资产级单元，`frame_key` 省略）或 `segment`（长序列分段单元，`frame_key = "seg:{index:04}"`，仅多段计划出现）；`input_digest` 与 `unit.input_digest` 一致。每次请求 `frame_manifest` 最多 64 项且编号/标签从 1 重新开始；`image_base64` 为带 1 起始编号的联络表/帧条 PNG（多段使用可容纳该段的 `contact_sheet`；单段帧序列保持 `filmstrip`，静态图/无序列保持 `contact_sheet`）；`segment.frame_indices` 为 manifest 帧在完整目标帧序列中的 0 起始下标，`segment.total_frames` 为目标帧总数，`segment.kind = "all"` 仅用于单段。2xx 响应 JSON：`{summary:string, description?:string, tags?:string[], applicable_scenes?:string[], avoid_scenes?:string[], stage_hints?:{start_frame?:string|u32, peak_frame?:string|u32, fade_frame?:string|u32}, stages?:array, confidence?:number(0..=1), frames_seen?:string[]}`。`summary` 必填且长度 ≤ 8192；`description` 为字符串（仅受响应体上限约束）；列表 ≤ 64 项、每项非空 ≤ 128 字符；`stages` 为最多 64 项的非空 JSON 对象数组；`confidence` 必须有限且在 `[0,1]`。`frames_seen` 省略时记录本请求 `frame_manifest` 的全部 `frame_key`；提供时必须为非空数组、最多 64 项、每项非空合法字符串（≤ 128 字符、不含控制字符）、无重复且全部属于本请求 manifest，否则返回 `provider_invalid_schema`。结果作为派生建议保存到 `analysis_results`（单段 `frame_key = ""`，分段 `frame_key = "seg:{index:04}"`，列保留 provider/model/version/`input_digest`），`result_json` 记录 `frames_seen` 与相对完整目标帧序列的 `coverage_intervals`，不写权威元数据。多段有效结果按分段顺序确定性聚合（摘要/描述去重拼接、标签/场景并集上限 128 项、`stage_hints` 取各阶段首个有效值，字符串优先匹配帧键，数字标签按该段 `frame_manifest` 的 1 起始编号还原为帧键，仅采纳该段 `frames_seen` 内的非空帧、`stages` 去重上限 64 项、`confidence` 取平均、`frames_seen` 取并集并附 `coverage` 完整/部分状态）后作为当前有效语义建议供检索与文本向量使用，部分覆盖也产生可用建议。
- `text_embedding`：`{asset_id, version_id, input_digest, text, fields:{title?,summary?,description?,category?,series?,applicable_scenes,avoid_scenes,notes?,tags}, aliases:[string], semantic_summary?, semantic_tags:[string], ocr:[{frame_key, track_id?, region:{x,y,width,height}, text}]}`（时间媒体带 `track_id` 以隔离多轨）。`input_digest` 与 `unit.input_digest` 一致；`text` 由非空权威文本字段、当前语义建议与当前有效 OCR 区域按固定标签行拼接（OCR 行格式 `ocr: <frame_key>@<x>,<y>,<width>,<height> <text>`，时间媒体以 `<track_id>:<frame_key>` 作为帧键，按 `(track_id,frame_key,y,x,width,height,text)` 排序；契约文本仅作提供方输入，摘要以 `input_digest` 为准）。2xx 响应 JSON：`{embedding:[number...]}`，必须非空、长度 ≤ 8192、每个元素有限且可表示为 f32。
- `visual_embedding`：`{asset_id, version_id, frame_key, input_digest, image_base64, mime:"image/png", width, height, source_digest, frame:{source_file, rect, rotated, trim, source_size, pivot, empty, fingerprint, pixel_sha256}}`。`input_digest` 与 `unit.input_digest` 一致；`image_base64` 为该帧未裁边显示画布（1:1、不缩放、不加编号/底色）的 RGBA PNG；`source_digest` 为源文件 Blob SHA-256。时间媒体采样帧输入以原始媒体帧键作 `frame_key`，并附加 `track_id`/`start_ms`/`end_ms`/`source_pts_ticks`/`time_base` 与 `frame.timed = true`；分析单元/结果/向量键使用 `"{track_id}:{frame_key}"`。2xx 响应 JSON 同上 `{embedding:[number...]}`。
- `ocr`：输入与 `visual_embedding` 相同（`{asset_id, version_id, frame_key, input_digest, image_base64, mime:"image/png", width, height, source_digest, frame:{source_file, rect, rotated, trim, source_size, pivot, empty, fingerprint, pixel_sha256}}`，时间媒体追加轨道/时间字段且输入 `frame_key` 为原始媒体帧键），`unit_kind = "frame"`，`frame_key` 为单元帧键（时间媒体为 `"{track_id}:{frame_key}"`，响应中的 `frame_key`/`frames_seen` 对应请求输入的原始媒体帧键）。2xx 响应 JSON：`{frame_key?:string, regions:[{text:string, region:{x:u32,y:u32,width:u32,height:u32}, confidence?:number(0..=1)}], confidence?:number(0..=1), frames_seen?:string[]}`。严格校验：顶层与区域对象拒绝未知字段；`regions` 必填、最多 256 项；`text` 必填且去空白后非空、不含控制字符（换行/制表符除外）、单区域 ≤ 1024 字符、总文本 ≤ 65536 字符；`region` 坐标非负、宽高 ≥ 1 且 `x+width <= 输入 width`、`y+height <= 输入 height`（越界为 `provider_invalid_schema`）；`confidence` 有限且在 `[0,1]`；`frame_key` 若提供必须等于单元帧键；`frames_seen` 若提供必须非空且每个键均等于单元帧键（否则 `provider_invalid_schema`），省略时记录 `[frame_key]`。空 `regions` 是合法的「无文字」成功结果。结果作为派生 OCR 区域保存到 `analysis_results`，不写权威元数据。
- `query_embedding`（读时查询向量，`assets.search` 内部按需调用）：`unit = {unit_kind:"query", modality:"text"|"visual", input_digest}`；`input = {modality, text, input_digest}`。`text` 为 Core 查询理解后的语义查询文本（`interpretation.terms` 以单个空格连接；无检索词时不发起），`input_digest = sha256(canonical_json({task_kind:"query_embedding", modality, text, provider_id, model, model_version, space_id, head_generation}))`（无索引头时 `head_generation = null`，`space_id` 按该提供方身份与任务组确定性计算）。2xx 响应 JSON 同上 `{embedding:[number...]}`，维度与有限值校验同其他向量任务。`modality = "text"` 使用 `text_embedding` 的能力/provider/策略，`modality = "visual"` 使用 `visual_embedding` 的能力/provider/策略（共享空间图文 provider 需同时声明对应能力，能力矩阵报告共享 `space_id`，但不做跨模态向量互相复用）。发起前要求策略 `enabled = true`、存在启用的具备对应能力的生效 provider（活跃索引头优先，无索引头时按策略解析）、库级日预算与全局并发名额可用；外部任务还需 `outbound_authorized = true`（本地任务免外调授权）。在短事务中按库本地日预留 `analysis_usage` 条目（`task_kind = "query_embedding"`、`asset_id/version_id/frame_key` 为 `NULL`、`cost_cents` 为该 provider 单次费用），事务外调用并受总请求时限与 4 MiB 响应上限约束，完成后结算（成功/失败/未知计入花费与 `failed`/`unknown` 状态，未发起 HTTP 的取消计入 `cancelled` 且不计花费），同时写 `analysis_outbound_log`（`asset_id/version_id/frame_key` 为空字符串）与 `audit`（命令 `analysis.provider.call`，资源 `query:<input_digest>`，不记录查询原文、请求体、响应体、API key 或 token）。每条路径一次搜索至多发起一次 `query_embedding`，且仅在过滤后的候选中存在当前有效向量时发起；未授权、配置缺失、预算/并发不足或调用失败时搜索继续以其他路径返回，并在 `retrieval.notes` 说明原因。

- `multimodal_rerank` 是只在检索时使用的可选能力。由管理员给当前 `visual_embedding` 提供方显式添加，复用该策略的启用和外发授权。每次搜索最多调用一次，发起前重新校验会话、每项活跃版本及元数据修订；使用活跃视觉索引头对应提供方配置，外部任务需外发授权，本地视觉任务免外调授权。与 `query_embedding` 共用并发、预算、超时、用量与日志规则，审计附有序的资产、版本和帧键及 `space_id`/`head_generation`。`unit = {unit_kind:"query", modality:"multimodal", input_digest}`，`input = {modality:"multimodal", text, input_digest, frames}`。`frames` 为 2–5 个按候选顺序排列的 `visual_embedding` 输入对象，PNG 的 Base64 字符总数上限为 4 MiB。输入摘要按 `query_embedding` 的规范化规则改用本任务与模态，纳入 `space_id`/`head_generation`，并额外纳入有序的 `frame_digests`（每帧的 `input_digest` 数组）。2xx JSON 响应 `{"scores":[0.9,0.4]}`，长度须与输入帧数相等，每项为 [0,1] 内有限数。模型无法添加候选或更改过滤条件。

**失败语义**：连接失败/超时（受总请求时限约束，慢速滴流响应同样超时）/非 2xx/非 JSON/字段类型或范围非法/响应超过 4 MiB 均为单元失败并记录稳定 `AnalysisUnitError.reason`：`provider_unreachable`、`provider_timeout`、`provider_http_status`（附 `http_status`）、`provider_invalid_json`、`provider_invalid_schema`、`provider_response_too_large`、`api_key_missing`。HTTP 响应解析对畸形或恶意输入（整数溢出的 `Content-Length`/chunk size、超大但可解析的 `Content-Length`、截断的头部/正文/chunk、非法十六进制或缺失 CRLF）使用边界检查并返回稳定的协议错误或超限错误，不 panic/越界；读时 `query_embedding` 与 `multimodal_rerank` 路径带 panic 防护并始终保持降级语义。调用前输入/预览准备失败为 `input_unavailable`（不计花费）；恢复或 worker 非预期终止为 `result_unknown`；晚到结果未采纳/输入或有效 provider 变化为 `input_changed`、版本变化为 `version_changed`、资产非活跃为 `asset_not_active`（单元状态 `skipped`）；固定单元目标提供方配置身份变化或不可用时为 `provider_changed`（单元失败或跳过），活跃索引头提供方身份不符时读时查询说明为 `provider_changed` 且调度等待映射为 `provider_disabled`；任务条目缺少单元/结果时分别回退 `unit_missing`/`result_missing`。错误 `message` 不含响应体、请求体、API key 或 token。

### 8.21 `admin.analysis.settings.*` 与 `admin.analysis.policy.*`

- 通道：仅 admin。`settings.set`、`policy.set` 为写命令并支持幂等键与审计；`get`/`list` 只读。
- `admin.analysis.settings.get` 参数 `{}`，结果 `AnalysisSettings {timezone, daily_budget_cents, max_concurrency}`；默认 `{timezone:"UTC", daily_budget_cents:0, max_concurrency:1}`。`timezone` 仅允许 `UTC`、`Z` 或固定偏移 `±HH:MM`（`-12:00`..`+14:00`）；`max_concurrency` 必须 ≥ 1。
- `admin.analysis.settings.set` 参数：`{timezone?, daily_budget_cents?, max_concurrency?}`（省略字段保持当前值；提供字段按上述规则校验）；结果 `AnalysisSettings`。写入库级共享设置，下一次派发/预算计算立即生效。
- `admin.analysis.policy.list` 参数 `{}`，结果 `{policies: AnalysisPolicy[]}`（固定顺序 `semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr`）。
- `admin.analysis.policy.get` 参数 `{task_kind}`，结果 `AnalysisPolicy`；未知 `task_kind` 为 `invalid_request`。
- `admin.analysis.policy.set` 参数 `AnalysisPolicy`：`{task_kind, enabled:bool, trigger:"auto"|"manual"|"scheduled", windows?:[{start_local:"HH:MM", end_local:"HH:MM"}], provider_id?:string|null, outbound_authorized:bool}`。`trigger = "scheduled"` 时 `windows` 必填非空，每项 `HH:MM` 合法且 `start_local < end_local`（同一本地日、左闭右开；不允许跨午夜）；其他 `trigger` 省略 `windows`（提供非空列表返回 `invalid_request`/`windows_not_allowed`）。`provider_id` 为 `null`/省略时按 `provider_id` 升序选择第一个具备该任务能力且启用的 provider；指定时使用该 provider（不存在/移除时等待 `provider_missing`，禁用或缺少能力时等待 `provider_disabled`）。结果 `AnalysisPolicy`。默认策略见 §7.6。启用 auto 只影响之后的变更，不回填既有积压。

### 8.22 `admin.analysis.batch.preview` / `submit`

- 通道：仅 admin。`preview` 只读（忽略幂等键，不写库、不发起 provider 调用）；`submit` 写命令，支持幂等键与审计。
- 参数 `AnalysisBatchParams { task_kind, asset_ids?:[uuid], asset_class?:"static_image"|"frame_sequence"|..., collection_id?:uuid, retry_failed?:bool }`（旧客户端仍可使用 `AnalysisBatchByClassParams { task_kind, asset_class, retry_failed?:bool }`）。`asset_ids`、`asset_class` 与 `collection_id` 三者互斥，同时提供两个及以上返回 `invalid_request`。按类型预演时查询当前活跃资产；`collection_id` 范围为该集合当前的活跃成员（阶段 2 的集合筛选），无效或已删除的集合 ID 得到空范围（零单元、零费用）。三者均省略表示全库活跃资产。正式提交时在提交事务内解析具体范围；活跃批次的合并判定比较实际解析出的资产范围。空集合对应零个单元，预计费用为零，只与同类空范围请求合并。按资产 ID 去重并保持稳定排序（按 `asset_id` 升序）。不存在、已清除、非活跃或格式非法的 `asset_ids` 列入 `excluded: [{asset_id, reason}]`（`reason`: `not_found` / `not_active` / `invalid_id`），不计入范围。`retry_failed = true` 时只把现有单元 `failed`/`unknown` 以及因任务取消（`error.reason = "job_cancelled"`）或固定提供方身份变化（`error.reason = "provider_changed"`）而 `skipped` 的单元重新列入待处理，同时把有效成功结果计为可复用；其他未完成单元不重排。
- 单元选择：按 §7.6 对范围内活跃资产当前版本生成适用单元（`task_kind` 为 `semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr` 或 `transcription`；时间媒体转写按 30 秒音频轨分段，无音频轨资产无适用单元；时间媒体 OCR/视觉按媒体索引采样故事板帧生成，需先完成媒体索引帧阶段）；有效结果（`input_digest` 与当前策略有效 provider/model/version 匹配）计入 `reusable_units`；其余为候选。候选先检查外部调用前置条件（`derived_paused`、`task_disabled`、`outbound_not_authorized`、`provider_missing`、`provider_disabled`）：受限单元计入 `restricted_units`，不入队调用；可派发单元计入 `pending_units`。`estimated_calls = pending_units`（`retry_failed=true` 时为可派发失败单元数），`estimated_cost_cents = estimated_calls * cost_cents_per_call`（无可用 provider 时为 0）。`wait_reason`：若存在受限单元且没有可派发单元，取首个（按固定优先级 `derived_paused` > `task_disabled` > `outbound_not_authorized` > `provider_missing` > `provider_disabled`）原因；无受限时为省略。`eligible_assets` 为范围内至少有一个适用单元的活跃资产数。`preview` 结果字段：`{task_kind, eligible_assets, pending_units, reusable_units, restricted_units, estimated_calls, estimated_cost_cents, wait_reason?, excluded:[{asset_id, reason}]}`。
- `submit` 返回 `{job_id, task_kind, status:"queued", unit_count, reused_count, estimated_cost_cents}`。`unit_count = pending_units + restricted_units`（本批次实际创建/合并的工作单元数，含受限等待单元），`reused_count = reusable_units`，`estimated_cost_cents = estimated_calls * cost_cents_per_call`。创建 `kind = "analysis_batch"` 任务（owner 为 admin，`library_visible = true`，data 会话可通过 `jobs.get` 查看），每个待处理/受限单元一个 job item；受限单元仍以 `queued` 状态和 `wait_reason` 留在分析队列，但 job 终态时其 item 计为 `waiting` 且不发起调用。
- **去重与合并**：当 `task_kind` 和 `retry_failed` 相同、均为普通批次（非 `switch` 切换批次，切换批次含 `switch = true` 与目标空间载荷且只与同目标切换批次复用）、活跃批次的实际资产范围覆盖本次请求、且包含本次所需的全部待处理与受限单元（含版本、处理单元、输入摘要、模型身份与 `provider_pinned` 标记）时，返回该活跃任务的同一 `job_id` 与提交结果，不重复入队；固定单元不与非固定批次互相复用；带幂等键的覆盖请求同样在同一事务记录幂等结果，作业终态后同键同参重试返回原 `job_id`，同键异参返回 `conflict`，且无权威变更时不追加审计。不同批次请求命中同一工作单元时复用/合并该单元（不重复创建单元），完成/失败结果同步到所有关联 job item。`retry_failed=true` 的单元选择确定性：当前目标（摘要与 provider/model/version 一致）的 `failed`/`unknown` 单元原地重新入队；当前目标存在活跃 `queued`/`running` 单元或其他未完成单元不重排；目标已变化时保留旧失败行并为当前目标创建新单元。
- **自动晋升联动**：语义分析结果成功结算并成为当前版本有效建议时，若库级标签晋升策略启用且满足条件，同一结算事务按 §8.29 写入晋升批次与逐标签所有权；同一版本先后多批晋升分别记录并可独立回滚/换版失效。
- **作业终态与等待项同步**：`succeeded`（全部排队单元成功）、`partial`（有成功且有失败或等待）、`failed`（无成功）。作业非终态期间，对应 `waiting` 单元的 job item 保持 `pending`，条件恢复后随单元成功/失败同步更新；仅当其余待处理项均已完成且剩余项全部为带 `wait_reason` 的排队单元时，才把这些 item 计为 `waiting`（结果保留 `wait_reason`）并结算终态。等待受限/预算的单元继续留在 `analysis_units`，待条件满足后由调度器在后续周期处理；终态结果一经固定不再因后续单元变化而修改。`retry_failed=true` 可显式重新入队失败/未知单元。`AnalysisUnitError`：`{reason, message, http_status?}`，`reason` 取 §8.20 失败语义列出的稳定值；`wait_reason` 仅取 §7.6 列出的稳定值。

### 8.23 `analysis.coverage` 与 `admin.analysis.usage`

- `analysis.coverage`：通道 data/admin；最低档位 `read_only`；只读。参数 `{asset_ids?:[uuid], collection_id?:uuid}`（`asset_ids` 省略为全库；提供时仅统计其中活跃资产，忽略无效/非活跃 ID。`collection_id` 提供时仅统计该集合的活跃成员，无效或已删除的集合 ID 使范围为空；与 `asset_ids` 同时提供时取交集）。结果 `AnalysisCoverageResult`：

| 字段 | 说明 |
|---|---|
| `total_active` | 范围内活跃资产数（分母） |
| `authoritative_descriptions` | `{covered, total}`：权威 `description` 非空（去除空白后非空）的活跃资产数 / 分母；不把模型建议计入 |
| `authoritative_tags` | `{covered, total}`：权威 `tags` 非空的活跃资产数 / 分母（含自动晋升的标签；标签来源不在此区分） |
| `collection_id?` | 回显请求的集合范围 |
| `machine_suggestions` | `{assets_with_suggestions, total}`：当前版本存在与当前生效 provider/model/version 及当前语义输入摘要匹配的语义建议的活跃资产数 / 分母 |
| `tasks` | `AnalysisTaskCoverage[]`（固定顺序 `semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr`、`transcription`） |
| `visual_partial_sequences` | `[{asset_id, version_id, processed_frames, applicable_frames}]`，列出 `0 < processed_frames < applicable_frames` 的活跃资产当前版本 |
| `ocr_partial_sequences` | `[{asset_id, version_id, processed_frames, applicable_frames}]`，列出 OCR 已处理部分适用帧的活跃资产当前版本 |
| `semantic_partial_sequences` | `[{asset_id, version_id, processed_frames, applicable_frames, processed_segments, applicable_segments, frames_seen, coverage_intervals:[{start_index, end_index, start_frame_key, end_frame_key, frame_count}]}]`，列出语义分析已部分覆盖（有有效分段/帧但尚未完整覆盖）的活跃资产当前版本；`frames_seen` 按目标帧顺序列出实际覆盖帧键，`coverage_intervals` 为连续区间（目标序列 0 起始下标，闭区间） |

- `AnalysisTaskCoverage`：`task_kind`、`covered_assets`、`partial_assets`、`waiting_assets`、`failed_assets`、`pending_assets`、`waiting: {wait_reason: unit_count}`、可选平铺等待计数 `waiting_derived_paused`/`waiting_task_disabled`/`waiting_outbound_not_authorized`/`waiting_provider_missing`/`waiting_provider_disabled`/`waiting_outside_schedule`/`waiting_budget`（值为 0 时省略）、`pending_units`/`running_units`（分别等于 `units_queued`/`units_running`，值为 0 时省略）、`units_total`、`units_queued`、`units_running`、`units_succeeded`、`units_failed`、`units_unknown`、`units_skipped`。当前版本结果仅按当前生效 provider/model/version 与当前输入摘要判定覆盖率；0 个适用帧的资产不计入该项分母；语义任务的工作单元按分段计（单段为 1 个资产级单元，长序列为多个分段单元），`covered` 要求全部分段结果有效且实际 `frames_seen` 并集覆盖全部目标帧。时间媒体转写按音频轨 30 秒分段计单元，`covered` 要求全部分段结果有效；`partial` 在帧级任务、语义分段或时间媒体转写部分分段有效时出现。OCR 字段不可读时该任务的 OCR 资产不计入分母/单元。资产分类互斥，优先级 `covered` > `partial`（部分有效：帧级任务或语义分段/部分帧响应可能出现）> `waiting`（存在带 `wait_reason` 的排队单元）> `failed`（存在 failed/unknown 单元）> `pending`。`machine_suggestions` 计入存在当前有效语义建议（含部分覆盖聚合建议）的活跃资产。
- `admin.analysis.usage`：通道 admin；只读。参数 `{day?:"YYYY-MM-DD"}`（默认当前库本地日）；非法日期 `invalid_request`。结果 `{day, timezone, daily_budget_cents, spent_cents, reserved_cents, remaining_cents, external_calls, external_spent_cents, local_calls, local_spent_cents, providers:[{provider_id, model, model_version, external_calls, local_calls, external_spent_cents, local_spent_cents, reserved_cents}], entries:[{job_id?, task_kind, asset_id?, version_id?, frame_key?, provider_id, model, model_version, cost_cents, status, created_at, settled_at?, failure_reason?, external}]}`。`external_calls`/`local_calls` 统计 `succeeded`/`failed`/`unknown` 完成调用次数（`reserved` 只计入对应保留费用）；`external_spent_cents`/`local_spent_cents` 为对应花费；`providers` 按 `(provider_id, model, model_version)` 汇总并按该顺序排序，`external` 缺省兼容为 `true`。`task_kind` 取 `semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr`、`transcription`、`query_embedding` 或 `multimodal_rerank`；读时查询条目 `job_id`/`asset_id`/`version_id`/`frame_key` 省略（`NULL`），仍共享库级日预算与费用合计。`spent_cents = sum(cost of succeeded|failed|unknown)`，`reserved_cents = sum(cost of reserved)`，`remaining_cents = max(daily_budget_cents - spent_cents - reserved_cents, 0)`（零费用调用成本为 0）。条目按 `entry_id` 升序。台账之和与库级预算及批次估算一致。

### 8.24 检索评估样例与报告

阶段 1.3 的固定评估集位于 `crates/shiori-core/tests/fixtures/eval_queries.json`（14 条冻结查询：13 条排序查询与 1 条无解查询），包含中性命名样本集（含颜色/方向/出现时机/位置不同的干扰项及命名子集）、与 `corpus_specs` 交叉核对的资产元数据/帧结构期望、冻结查询、可接受/必须排除的资产或 `asset_id#frame_key` 目标及无解标记。报告记录词法基线与混合检索在相同样本、索引代次与模型配置下的 Recall@5、MRR、nDCG@5、无结果正确率、硬约束违反数、权限/已删除/过期版本泄露数与调用量；阈值断言与可复现命令由 `crates/shiori-core/tests/hybrid_search.rs` 的评估测试提供。评估只使用合成样本与本地确定性 stub provider，不提交临时产物或真实素材。

### 8.25 `assets.revert_metadata`

- 通道：data（需 `metadata_write`）或 admin；写命令，支持幂等键、`dry_run` 与 `atomic`。
- 参数 `RevertMetadataParams { dry_run?: bool, atomic?: bool, approval_id?: string, items: RevertMetadataItem[] }`（1–100 项）；每项 `{ asset_id, expected_metadata_revision, to_revision, fields? }`：
  - `to_revision` 必须满足 `1 <= to_revision < 当前 metadata_revision`；否则逐项 `invalid_request`（`field = "to_revision"`，`reason = "invalid_to_revision"`）。
  - `fields` 省略时回退全部描述性字段（固定顺序，含 `relations`，不含 `collections`）；提供时为 1–10 个可写描述性字段名（去重后按固定顺序处理），未知或不可回退的字段名（含 `collections`、`tags_add` 等）为逐项 `invalid_request`（`field = "fields"`，`reason = "unknown_field"`，`details.value` 指出取值）。
- `approval_id` 规则同 §8.11：用于 §8.41 中 `assets.revert_metadata` 单项受限字段审批；`dry_run = true` 时提供返回 `invalid_request`（`field = "approval_id"`，`reason = "not_allowed_with_dry_run"`）；提供 `approval_id` 时 `items` 必须恰为 1 项，多项返回请求级 `invalid_request`（`field = "items"`，`reason = "single_item_required"`）且不写状态。字段策略拒绝且 `approval_policy.restricted_field_approval = true`、非 `dry_run` 时，逐项错误追加 `approval_required`、`approval_action: "assets.revert_metadata"`、`approval_id`、`expires_at`（若未携带匹配审批）。携带匹配已批准审批重发成功后在同一权威事务消耗审批并于审计记录 `approval_id`。
- 行为：按修订历史重建 `to_revision` 时各字段的权威值（修订 1 之前视为全部缺失），与当前值比较，仅有差异的字段构成变更。字段策略与人工值保护对将变化的字段同样生效（错误形状同 §8.11）。无差异时条目为 `unchanged`（`dry_run` 时 `would_unchanged`），不递增修订、不写历史/审计；有差异且 `dry_run = true` 时为 `would_update`，`changed_fields` 为将恢复的字段（按 §6.3 顺序模拟并回滚；对 `tags` 的显式回退同样接管晋升标签）；有差异且正式执行时写入新修订（`metadata_revision = 旧 + 1`），变更字段的 `field_sources` 为调用者来源（`review_status` 规则同 §8.11，`based_on_version_id` 取当前版本），历史条目记录各字段 before/after，审计命令 `assets.revert_metadata`（资源 `asset:<id>`，`detail = {previous_metadata_revision, to_revision, changed_fields}`），outbox `derived.metadata_stats`，事件 `asset.metadata_reverted {asset_id, metadata_revision, previous_revision, to_revision, changed_fields}`，并按文本向量策略调度受影响的文本向量。
- 结果：`UpdateMetadataResult`（同形；`items[].skipped_fields` 不出现，`atomic` 回显）。
- 逐项错误：`invalid_request`、`not_found`、`conflict`/`asset_not_active`、`stale_revision`、`out_of_scope`/`field_restricted`、`conflict`/`human_value_protected`；`atomic` 中止见 §6.2。

```json
{"protocol_version":"1","id":"r42","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"status":"updated","changed_fields":["tags"],"metadata_revision":4}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

### 8.26 `assets.review_metadata`

- 通道：data（需 `metadata_write`，且主体必须为 `human`）或 admin。AI 主体调用时每个条目返回 `out_of_scope`（`details.reason = "review_requires_human"`）。写命令（写审计与字段来源的复核信息，不改变字段值与 `metadata_revision`），支持幂等键、`dry_run` 与 `atomic`。
- 参数 `ReviewMetadataParams { dry_run?: bool, atomic?: bool, items: ReviewMetadataItem[] }`（1–100 项）；每项 `{ asset_id, expected_metadata_revision, fields: string[] }`，`fields` 为 1–10 个可写描述性字段名（`collections`、`tags_add` 等不是可复核字段，出现即请求级 `invalid_request`，`field = "fields"`，`reason = "unknown_field"`）。
- 逐项行为与顺序：资产不存在/已清除 → `not_found`；`trashed` → `conflict`/`asset_not_active`；修订不符 → `stale_revision`；AI 主体 → `out_of_scope`；列出的字段当前必须有值，缺失时逐项 `invalid_request`（`reason = "field_missing"`，`field` 为首个缺失字段）。随后逐字段判定：来源 `review_status = "accepted"` 记为未变化；为 `unreviewed`（AI 写入或自动晋升）的字段在正式执行时置为 `accepted`，并写入 `reviewed_at`（提交时间）与 `reviewer_id`（会话主体 ID 或 `local-admin`），`kind`、`written_at`、`policy`、`promotion_batch` 等其余来源信息保持不变。全部字段未变化 → `unchanged`（`dry_run` 时 `would_unchanged`）；有字段将复核 → `dry_run` 时 `would_review`，正式执行时 `reviewed`。
- 审计命令 `assets.review_metadata`（资源 `asset:<id>`，`detail = {fields, metadata_revision}`）；有条目变化时写事件 `asset.metadata_reviewed {asset_id, fields}`（`fields` 为本次复核的字段并集）。不递增修订、不写 outbox、不触发向量或索引更新；没有权威变更的成功响应（全部 unchanged）仍按幂等键记录重放结果。
- 结果 `ReviewMetadataResult { dry_run, atomic, items: [{asset_id, ok, error?, applied, status: "reviewed" | "unchanged" | "would_review" | "would_unchanged" | "failed", fields: [string], metadata_revision?}], success_count, failure_count, status }`；`fields` 为本次实际（或将要）复核的字段；`metadata_revision` 仅在 `ok = true` 时给出（失败条目没有可知的修订号）。

```json
{"protocol_version":"1","id":"r43","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"status":"reviewed","fields":["description","tags"],"metadata_revision":3}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

### 8.27 `admin.field_policy.get` / `list` / `set`

- 通道：仅 admin。`set` 为写命令，支持幂等键与审计；`get`/`list` 只读。
- `FieldPolicy { field, mode: "open" | "restricted", allowed_kinds: FieldSourceKind[], updated_at }`。`allowed_kinds` 只允许 `ai` 与 `human`；`mode = "open"` 时必须为空数组（提供非空列表返回 `invalid_request`，`field = "allowed_kinds"`，`reason = "not_allowed"`）；`mode = "restricted"` 时可为空数组（仅管理员通道可写）。
- `list` 参数 `{}`，结果 `{policies: FieldPolicy[]}`，固定顺序 `title, summary, description, category, series, applicable_scenes, avoid_scenes, notes, tags, relations`。新库与迁移后的库默认全部 `open`。
- `get` 参数 `{field}`，结果 `FieldPolicy`；未知字段 `invalid_request`（`field`、`reason = "unknown_field"`）。
- `set` 参数 `{field, mode, allowed_kinds?}`（`allowed_kinds` 省略按 `[]`），结果 `FieldPolicy`。相同值重复设置幂等（不改 `updated_at`、不追加审计）。审计命令 `admin.field_policy.set`，detail 含前后 `mode` 与 `allowed_kinds`。
- 策略只约束 data 通道上的 `assets.update_metadata` 与 `assets.revert_metadata`；管理员通道与导入 manifest 的初始元数据不受限制。

```json
{"protocol_version":"1","id":"r44","ok":true,"result":{"field":"notes","mode":"restricted","allowed_kinds":["human"],"updated_at":"2026-12-19T10:00:00Z"}}
```

### 8.28 `collections.list` / `collections.update`

- `collections.list`：通道 data/admin；最低档位 `read_only`；只读。参数 `{collection_ids?:[uuid]}`（≤ 100；省略为全部，未知 ID 忽略，超过 100 个 `invalid_request`）。结果 `{collections: CollectionView[]}`，按 `name` 升序。`CollectionView {collection_id, name, description?, revision, member_count, created_at, updated_at}`；`member_count` 只计 `active` 成员。
- `collections.update`：通道 data（需 `metadata_write`）或 admin；写命令，支持幂等键、`dry_run` 与 `atomic`。参数 `{dry_run?: bool, atomic?: bool, operations: CollectionOperation[]}`（1–100 项）；每个操作必须且只能包含其 `op` 对应的字段（多余字段 → 请求级 `invalid_request`，`details.field` 指出）：
  - `{op: "create", name, description?}`：`name` trim 后 1–128 字符（否则 `invalid_request`，`reason = "invalid_name"`）；库内唯一（重复 → `conflict`，`reason = "collection_name_exists"`）；`description` ≤ 1024 字符。
  - `{op: "rename", collection_id, expected_revision?, name?, description?}`：`name` 与 `description` 至少提供其一（否则 `invalid_request`，`reason = "missing_field"`）；改名唯一性同上（改为自身现有名称不算冲突）；`description` 为空串时清除描述。
  - `{op: "delete", collection_id, expected_revision?}`：删除集合及其全部成员关系（成员资产按下面的规则各写一条元数据修订）。
  - `{op: "add_members" | "remove_members", collection_id, asset_ids: [uuid]}`：`asset_ids` 1–100 项，去重后保持首次出现顺序。
  - 未知 `op` 值 → 请求级 `invalid_request`（`field = "op"`，`reason = "invalid_value"`）。
- 规则：
  - 集合不存在或已删除 → 该操作 `not_found`；`expected_revision` 与集合当前 `revision` 不符 → `stale_revision`（`details.current = {collection_id, revision, name, description?}`）。
  - 成员操作逐资产处理：不存在/已清除 → 该资产 `not_found`；`add_members` 遇 `trashed` 资产 → `conflict`/`asset_not_active`；`remove_members` 允许移除 `trashed` 成员；已是或不是成员 → 该资产 `unchanged`。
  - **成员变化推进资产元数据修订**：每次使资产集合成员实际变化的操作（加入、移除、集合删除）为该资产写入新元数据修订（`+1`），历史条目 `{field: "collections", before, after}`（值为按 `collection_id` 升序的集合 ID 列表，空为 `null`），`field_sources.collections = {kind, written_at, ...}`（`review_status = "accepted"`，`kind` 取调用者：AI 会话为 `ai`、人类会话为 `human`、管理员通道为 `admin`），审计（命令 `collections.update`，资源 `collection:<id>`，`detail` 含 `op` 与实际增删的 `asset_ids`），outbox `derived.metadata_stats`，事件 `asset.metadata_updated {asset_id, metadata_revision, previous_revision, changed_fields: ["collections"]}`。`kind = "ai"` 的成员变更不受人工值保护限制（集合成员由 `collections.update` 专门维护）。
  - 集合自身 `revision` 在每次使其发生实际变化的成功操作后 `+1`（改名/改描述/成员实际增删）；无变化的操作不递增。
  - 事件：`collection.created`、`collection.updated`（改名、改描述或成员实际变化时）、`collection.deleted`。
  - 集合与集合成员是元数据：不改变资产位置、版本、生命周期与访问范围；回收站资产保留成员关系，恢复后仍在原集合；物理清除时删除其成员关系（不产生修订）。
- 结果 `CollectionsUpdateResult {dry_run, atomic, status, success_count, failure_count, operations: CollectionOperationResult[]}`，与请求 `operations` 同序；每项 `{index, op, ok, error?, collection_id?, name?, revision?, status, added?: [asset_id], removed?: [asset_id], unchanged?: [asset_id], failed?: [{asset_id, error}]}`。`name` 可选（`None` 不序列化）：`create` 成功（含 `dry_run`）返回规范化后的名称；`rename` 成功、`unchanged`、`would_unchanged` 或仅修改 `description` 返回最终或当前名称；`delete`、`add_members`/`remove_members` 与失败项省略。冲突错误的 `error.details.current.name` 保持不变。`status` 取 `applied`、`partial`（成员操作部分资产失败且至少一个成功）、`unchanged`、`would_apply`、`would_unchanged`、`failed`。`ok = false` 当且仅当操作整体失败（`not_found`/`conflict`/`invalid_request`/`stale_revision`，`error` 为该错误）或成员操作列出的全部资产都失败（此时 `error` 为首个失败，`failed` 列出全部）；`ok = true` 且有 `failed` 时 `status = "partial"`。`success_count`/`failure_count` 按 `ok` 统计；顶层 `status` 为 `succeeded`/`partial`/`failed`。
- `dry_run = true`：校验与逐资产判定照常，返回 `would_apply`/`would_unchanged` 与将新增/移除的资产；`create` 不生成 ID（`collection_id` 与 `revision` 省略）；不写入、不递增任何修订、不写审计与幂等记录。
- `atomic`：见 §6.2，`details.failures[]` 条目以 `collection_id?` 标识。CLI `collection` 命令的文本与 `--json` 输出同步包含该可选 `name`（有值时在 `revision=<n>` 后追加 ` name=<name>`）。

成功示例（创建集合并加入两个成员）：

```json
{"protocol_version":"1","id":"r45","ok":true,"result":{"dry_run":false,"atomic":false,"status":"succeeded","success_count":2,"failure_count":0,"operations":[{"index":0,"op":"create","ok":true,"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","name":"特效","revision":1,"status":"applied"},{"index":1,"op":"add_members","ok":true,"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":2,"status":"applied","added":["018f4c2a-0000-7000-8000-000000000001","018f4c2a-0000-7000-8000-000000000002"]}]}}
```

失败示例（集合重名）：

```json
{"protocol_version":"1","id":"r46","ok":true,"result":{"dry_run":false,"atomic":false,"status":"failed","success_count":0,"failure_count":1,"operations":[{"index":0,"op":"create","ok":false,"status":"failed","error":{"code":"conflict","message":"collection name already exists","retryable":false,"details":{"reason":"collection_name_exists","current":{"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":1,"name":"特效"}}}}]}}
```

### 8.29 `admin.tag_promotion.get` / `set` / `list` / `revert`

- 通道：仅 admin。`set` 与 `revert` 为写命令，支持幂等键与审计；`get`/`list` 只读。
- `get` 参数 `{}`，结果 `TagPromotionPolicy {enabled: bool, min_confidence: number, updated_at}`；新库默认 `{enabled: false, min_confidence: 0.8}`。`set` 参数 `{enabled?, min_confidence?}`（省略字段保持当前值；`min_confidence` 为有限数且在 `[0, 1]`，否则 `invalid_request`），结果同上；相同值重复设置幂等。审计命令 `admin.tag_promotion.set`。
- **自动晋升**：策略 `enabled = true` 时，语义分析结果成功结算并成为资产当前版本的有效语义建议后，在同一结算事务中执行：取当前有效建议的 `tags` 按 §7.1 归一化，只保留归一化后属于受控词表的标签（低风险标签），且建议 `confidence`（省略按 1）≥ `min_confidence`，再剔除资产已有的标签。有新增标签时为资产写入新元数据修订（`+1`），`field_sources.tags = {kind: "system", written_at, policy: "tag_promotion", promotion_batch, based_on_version_id: 当前版本, review_status: "unreviewed"}`，历史条目 `{field: "tags", before, after}`，审计（命令 `metadata.tag_promotion`，主体 `system`，detail 含批次、新增标签、前后修订与 provider/model/version），outbox `derived.metadata_stats`，事件 `asset.metadata_updated`（`changed_fields: ["tags"]`，另含 `promotion_batch`），并写入一条晋升记录及逐标签所有权行。`promotion_batch` 取该分析单元所属任务的 `job_id`，自动触发（无任务）时为 `"auto"`。逐标签所有权保存在 `tag_promotion_tags`（schema v13：`promotion_id`、`asset_id`、`tag`、`batch_key`、`version_id`、`added_at`、`taken_over_at`、`reverted_at`，主键 `(promotion_id, tag)`）；同一版本可先后存在多个批次，每个标签精确归属引入它的批次。策略关闭、无合格标签或资产非活跃时不写权威状态；语义建议始终保留在派生层。晋升后的标签字段对 AI 会话而言来源为 `system`，不受人工值保护限制，可被 `fill_missing` 之外的补丁显式重写。
- `TagPromotion {promotion_id, batch_key, asset_id, version_id, from_revision, to_revision, tags: [string], provider_id, model, model_version, created_at, reverted_at?}`；`promotion_id` 为递增整数（u64），不是 UUID。`list` 参数 `{batch_key?, asset_id?}`，结果 `{promotions: TagPromotion[]}`，按 `promotion_id` 升序，最多 500 条；同版本多批晋升表现为多条按批次分开的记录。
- **显式重写与接管**：任何非晋升路径的元数据写入实际改变 `tags` 字段时（`assets.update_metadata` 的合并或仅补缺失补丁、`assets.revert_metadata` 等，包括 AI、人类与管理员写入），Core 在同一事务中把该资产所有仍有效（`taken_over_at IS NULL` 且 `reverted_at IS NULL`）的 `tag_promotion_tags` 行标记 `taken_over_at = 提交时间`；这些标签自此由显式写入拥有，后续按批回滚或换版失效不再移除。此后新的晋升批次继续为其新增标签写入新的所有权行。`field_sources.tags` 按普通写入规则记录调用者来源（不再带晋升 `policy`/`promotion_batch`）。
- **换版失效**：资产当前版本变化（换内容、修改帧结构、恢复历史内容产生新版本）时，Core 在创建新版本的同一事务中检查所有未回滚晋升记录及 `tag_promotion_tags`：移除版本不是新当前版本、仍有效归属（`taken_over_at IS NULL` 且 `reverted_at IS NULL`）且仍存在于权威标签的标签（覆盖同一旧版本的全部晋升批次），写新元数据修订（来源 `kind: "system"`、`policy: "tag_promotion_invalidate"`、`based_on_version_id = 新版本`、`review_status: "accepted"`），把所有旧版本未回滚记录及对应所有权行标记 `reverted_at = 提交时间`；审计 `metadata.tag_promotion_invalidate`，detail 含 `{asset_id, version_id, removed_tags, promotion_batches, promotion_batch?}`（仅一个批次时附 `promotion_batch`），事件 `asset.metadata_reverted {asset_id, metadata_revision, previous_revision, changed_fields: ["tags"], reason: "version_changed", promotion_batches, promotion_batch?}`。已被显式接管或已被显式删除的标签不受影响；若没有任何标签需要移除则不产生修订与审计/事件，但仍退役旧版本记录。若标签字段已被显式重写（来源不带晋升 `policy`），旧版本记录同样退役，但不再移除标签。
- **按批回滚** `revert` 参数 `{batch_key, dry_run?: bool}`：批次内没有任何记录时 `not_found`。对 `reverted_at` 为空的记录逐资产处理：只移除该批次在 `tag_promotion_tags` 中仍有效归属（`taken_over_at IS NULL` 且 `reverted_at IS NULL`）且仍存在于权威标签的标签，写新修订（来源 `kind: "admin"`、`review_status: "accepted"`、`based_on_version_id = 当前版本`、来源不带晋升 `policy`），审计 `metadata.tag_promotion_revert`，事件 `asset.metadata_reverted {…, changed_fields: ["tags"], reason: "promotion_reverted", promotion_batch}`，结果 `reverted`（`dry_run` 时 `would_revert`）；没有可移除标签（包括已被显式接管、同批标签已被换版/其他批次处理或字段已显式重写）时只标记该批记录与所有权行 `reverted_at`、不改标签，结果 `unchanged`；资产已清除 → `not_found`（记录不标记）。`items` 按 `promotion_id` 升序只列本批当前未回滚涉及的资产；结果 `{batch_key, dry_run, items: [{asset_id, ok, error?, applied, status: "reverted" | "unchanged" | "would_revert" | "failed", removed_tags: [string], metadata_revision?}], success_count, failure_count, status}`；`dry_run` 不写入任何状态。同幂等键同参重放返回原结果；批次此前已全部回滚时返回空 `items`、`success_count = 0`、`failure_count = 0`、`status = "succeeded"`，不重复修改审计或标签。

```json
{"protocol_version":"1","id":"r47","ok":true,"result":{"enabled":true,"min_confidence":0.8,"updated_at":"2026-12-19T10:00:00Z"}}
```

### 8.30 `admin.controlled_terms.list` / `set`

- 通道：仅 admin。`set` 为写命令，支持幂等键与审计；`list` 只读。
- `list` 参数 `{}`，结果 `{terms: [{canonical, aliases: [string]}]}`，按 `canonical` 升序（含迁移预置的词）。
- `set` 参数 `{canonical, aliases: [string]}`：`canonical` trim 后 1–64 字符且非空；`aliases` ≤ 32 项，每项 trim 后 1–64 字符、非空、不等于规范名称、列表内不重复（ASCII 大小写不敏感），否则 `invalid_request`（`field = "aliases"`）。别名不得与其他词的规范名称或别名冲突（ASCII 大小写不敏感），冲突返回 `conflict`（`reason = "alias_conflict"`，`details.canonical` 为冲突的既有词）。规范名称已存在时整体替换其别名列表。结果 `{term: {canonical, aliases}}`；相同值重复设置幂等。变更后把 `search_documents_reconcile` 标记为 `true`，协调器重建搜索文档并递增 `index_generation`。受控词表不提供删除。

```json
{"protocol_version":"1","id":"r48","ok":true,"result":{"term":{"canonical":"受击反馈","aliases":["hit feedback","impact feedback"]}}}
```

### 8.31 `admin.audit.read`

- 通道：仅 admin；读取本身写一条 `admin.audit.read` 审计（detail 记录过滤条件与返回条数），不包含被读取的内容副本。
- 参数 `{after_seq?: u64, limit?: u32, asset_id?: uuid, session_id?: uuid, command?: string, result?: "ok" | "error"}`：`after_seq` 默认 0（从最早的记录开始，按 `seq` 升序）；`limit` 默认 100，范围 1–500（超范围 `invalid_request`）。`asset_id` 匹配资源 `asset:<id>`，`session_id` 匹配会话，`command` 与 `result` 精确匹配。
- 结果 `{events: AuditEventView[], next_seq: u64, has_more: bool}`；`next_seq` 为最后一条的 `seq`（无结果时等于 `after_seq`），`has_more` 表示之后仍有匹配记录。`AuditEventView {seq, at, principal: {kind, id}?, session_id?, adapter?, request_id?, command, resource?, result, error_code?, detail}`。审计内容不包含 token、密钥或未授权内容；`detail` 与写入时的差异摘要一致。

```json
{"protocol_version":"1","id":"r49","ok":true,"result":{"events":[{"seq":12,"at":"2026-12-17T10:05:00Z","principal":{"kind":"ai","id":"agent-claude"},"session_id":"018f4c2a-0000-7000-8000-0000000000aa","adapter":"mcp","request_id":"req-7","command":"assets.update_metadata","resource":"asset:018f4c2a-0000-7000-8000-000000000001","result":"ok","detail":{"previous_metadata_revision":1,"metadata_revision":2,"changed_fields":["description"]}}],"next_seq":12,"has_more":false}}
```

### 8.32 `assets.frame_structure.detect`

- 通道：data（需 `full_content_write`）或 admin；只读；忽略幂等键。不创建草稿或资产，仅读取受控来源并返回候选帧结构。
- 参数 `DetectFrameStructureParams { root_id?, upload_id?, source }`；`root_id` 与 `upload_id` 必须且只能提供一个，来源解析、越权、缺失与解码限制同 §8.8（静态图 PNG/JPEG/PSD、64 MiB、单边 8192、总像素上限；不支持类型 `unsupported_type`）。`source` 指向主图文件。
- 候选来源与顺序：
  1. **图集描述**（`source_kind = "atlas_description"`）：读取同级目录中与主图同名的 `<stem>.json`（≤1 MiB，单文件、不执行脚本），识别 Aseprite JSON（`frames` 数组/对象、可选 `meta.frameTags` 与逐帧 `duration`、`meta.size`）以及 TexturePacker 风格 JSON（`frames` 中的 `frame` 矩形与可选 `rotated`/`trimmed`/`spriteSourceSize`/`sourceSize`）；解析成功产生 `explicit` 候选（帧键 `f00..` 或按标签序列重排；有 `frameTags` 时按标签生成序列，否则生成默认序列），置信度 `0.95`。解析失败或格式不支持时不报错，继续后续候选。
  2. **前景投影与单元格一致性自动检测**（`source_kind = "detected"`）：透明像素占比至少 5% 时以 Alpha 为前景，否则以四角中位背景色的最大通道差（亮度）为前景；对解码图片计算全图每列/每行前景投影和最大边 384 像素的缩略前景图。规则网格只按整图均分提出候选：`origin = [0, 0]`、`gap = [0, 0]`、`cell = [floor(source_width / columns), floor(source_height / rows)]`，不生成带偏移或间隙的候选（需要偏移的素材使用 `explicit` 显式帧）。列/行切分数枚举范围 `1..=min(64, 边长 / 16)`；内部边界在前景投影能量低（`<= 8%` 局部能量）或低谷且边界跳变显著时为有效缝隙；仅所有内部边界有效的切分轴参与候选。候选单元格需活跃比例 `>= 0.70` 且相邻单元格 12×12 缩略前景 Pearson 一致性 `>= 0.25`；当单轴无有效缝隙导致无候选时，允许另一轴存在有效缝隙且一致性 `>= 0.50`、显著高于不切分回退（提升 `>= 0.15`）的整图候选。按全分辨率前景判定完全空槽写入 `empty_keys`（保留仅有微弱非透明像素的保持帧），每个候选生成默认序列（帧序为所有非空槽位，`fps = 12`、`loop = false`，并附 `timing_assumed` 警告提示调整）与 `frame_structure_summary`；同时按草稿预览画布预算过滤无法渲染的候选。候选按单元格一致性、缝隙质量与槽位数的加权置信度降序，最多 5 个；透明/前景内容不足、无可信规则分隔或未通过一致性判定时只返回 `single` 回退。透明检测候选 `label` 为 `alpha projection {columns}x{rows}`，不透明亮度检测为 `luminance projection {columns}x{rows}`。
  3. **回退**（`source_kind = "single"`）：`{ mode: "single" }`，置信度 `0.1`，始终附在最后。
- 结果 `DetectFrameStructureResult { source, source_width, source_height, source_sha256, candidates: [DetectFrameStructureCandidate] }`；候选 `{ candidate_id, source_kind: "atlas_description" | "detected" | "single", label, confidence, frame_structure: FrameStructureSpec, frame_structure_summary, warnings }`。`candidate_id` 在本次请求内稳定（如 `description`、`detected-1`、`single`）。候选只供确认/预演，用户修正后把 `frame_structure` 提交给 `assets.import.plan`、`assets.set_frame_structure` 或 `assets.replace_content`；Core 在提交时按 §9.1 重新校验，不信任候选摘要。
- 模型包（`model` 类别）：直接返回 `unsupported_type`（`reason = "unsupported_asset_class"`），`details.capability` 含 `asset_class = "model"`、`format_id`、`parse_state` 与 `preview_via = "content.preview"`，不尝试 PNG 解码；模型预览走 `previews.model`/`content.preview`。
- 错误：`invalid_request`、`not_found`、`out_of_scope`、`unsupported_type`、`capability_required`、`unauthenticated`。

```json
{"protocol_version":"1","id":"r50","ok":true,"result":{"source":"atlas/upward_burst.png","source_width":256,"source_height":128,"source_sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","candidates":[{"candidate_id":"detected-1","source_kind":"detected","label":"alpha projection 4x2","confidence":0.86,"frame_structure":{"mode":"grid","grid":{"columns":4,"rows":2,"origin":[0,0],"cell":[64,64],"gap":[0,0],"order":"row_major"},"empty_keys":["f07"],"sequences":[{"name":"default","frames":["f00","f01","f02","f03","f04","f05","f06"],"fps":12.0,"loop":false}]},"frame_structure_summary":{"mode":"grid","slot_count":8,"empty_slot_count":1,"cell_width":64,"cell_height":64,"playback_frame_count":7,"fps":12.0,"loop":false,"total_duration_ms":583.3333333333334,"default_sequence":"default"},"warnings":[{"code":"timing_assumed","message":"timing defaults to 12 FPS and non-looping; adjust before import","details":{}}]}]}}
```

### 8.33 `assets.set_frame_structure`

> 基于历史基线的播放语义合并与冲突决定记录见 §8.69 `assets.merge_frame_structure`；合并复用本节规范化、版本、差异与审计语义。

- 通道：data（需 `full_content_write`）或 admin；写命令，支持幂等键与 `dry_run`。
- 参数 `SetFrameStructureParams { asset_id, expected_version, frame_structure, dry_run? }`。`expected_version` 必须等于当前版本，否则 `stale_version`；资产不存在/已清除 `not_found`（`purged` 附 `reason = "asset_purged"`），回收站资产 `conflict`（`reason = "asset_not_active"`）。
- 行为：
  - 复用当前版本的全部 FileRef 与 Blob（不重新暂存、不写 Blob）；按当前版本各文件尺寸（主文件或各 FileRef 的技术事实）对 `frame_structure` 执行 §9.1 校验；帧级错误以请求级 `invalid_request` 返回并带对应 `reason`/`slot_index`/`frame_key`/`source_file_ordinal` 等细节。
  - 变更判定：比较规范化后的 FrameMap（模式、网格描述、逐帧来源/矩形/空帧/旋转/裁边/源尺寸/pivot 与顺序）与 Sequences（名称、播放列表、FPS/逐帧时长、循环、pivot）。完全相同则 `changed = false`，不创建版本，返回 `unchanged`/`would_unchanged`；任何差异（包括只改 FPS、循环、pivot、空帧、帧顺序或时长）均产生新版本。
  - `dry_run = true`：校验并计算新结构与 `diff`，不写权威/Blob 引用/审计/幂等记录（`changed = false` 时同样不写）；结果 `status = "would_update"` 或 `"would_unchanged"`、`plan: PlannedVersion`（仅 `would_update`）、`version` 省略、`current_version_id` 仍为旧版本。
  - 正式执行且有变化：创建新 `version_id`、`version_number = 旧最大 + 1`、`origin = "structure_update"`，复制当前版本 `file_refs` 与版本级技术事实，写入新 FrameMap/Sequence/摘要，更新 Asset 当前版本/`asset_class`/`updated_at`，按 §8.29 处理晋升标签换版失效并按 §7.1 清除基于旧版本的 AI 描述性字段（均写新修订并保留历史），写审计（`assets.set_frame_structure`，资源 `asset:<id>`，detail 含前后版本、帧数、`diff.changed` 等）、outbox（`derived.version_stats`、`derived.preview`、`derived.search_document` 可选）、事件 `asset.version_created`（`origin = "structure_update"`）并递增 `index_generation`；元数据修订只在标签失效时递增。
  - `diff` 字段：`FrameStructureDiff { changed, mode_changed, grid_changed, frame_keys_added, frame_keys_removed, frames_changed: [{frame_key, fields: ["source_file"|"rect"|"empty"|"rotated"|"trim"|"source_size"|"pivot"]}], frames_reordered, sequences_added, sequences_removed, sequences_changed: [{name, fields: ["frames"|"fps"|"frame_durations_ms"|"loop"|"pivot"]}] }`；数组按稳定顺序（帧键或名称升序，变化字段按列出的固定顺序）。
- 结果 `SetFrameStructureResult { asset_id, dry_run, applied, changed, status: "updated" | "would_update" | "unchanged" | "would_unchanged", previous_version_id, current_version_id, new_version_id?, version?, plan?, diff, warnings }`。正式有变化时 `new_version_id = current_version_id`、`version = VersionView`、`plan` 省略；`dry_run` 有变化时 `plan` 给出拟生成版本、`version` 省略；无变化时 `applied = false`。
- 错误：`stale_version`、`not_found`、`conflict`、`invalid_request`、`capability_required`。

```json
{"protocol_version":"1","id":"r51","ok":true,"result":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","dry_run":true,"applied":false,"changed":true,"status":"would_update","previous_version_id":"018f4c2a-0000-7000-8000-000000000002","current_version_id":"018f4c2a-0000-7000-8000-000000000002","plan":{"asset_class":"frame_sequence","technical_facts":{"mime":"image/png"},"file_refs":[],"frame_map":{"mode":"grid","frames":[]},"sequences":[],"frame_structure_summary":{"mode":"grid","slot_count":8,"empty_slot_count":1}},"diff":{"changed":true,"mode_changed":false,"grid_changed":false,"frame_keys_added":[],"frame_keys_removed":[],"frames_changed":[],"frames_reordered":false,"sequences_added":[],"sequences_removed":[],"sequences_changed":[{"name":"default","fields":["fps"]}]},"warnings":[]}}
```

### 8.34 `assets.move`

- 通道：data（需 `full_content_write`）或 admin；批量写命令，支持幂等键与 `dry_run`。
- 参数 `MoveAssetsParams { dry_run?: bool, items: MoveAssetItem[] }`（1–100 项）；每项 `{ asset_id, expected_version?, expected_placement?: Placement, placement: Placement }`。`placement.path` 必须符合 §7.1，否则逐项 `invalid_request`（`field = "placement.path"`，`reason = "invalid_placement_path"`）；`expected_placement` 同样校验。
- 逐项行为与顺序：资产不存在/已清除 → `not_found`（`purged` 附 `asset_purged`）；资产 `trashed` → `conflict`（`reason = "asset_not_active"`）；`expected_version` 不符 → `stale_version`；`expected_placement` 提供且与当前 `placement.path` 不同 → `conflict`（`reason = "placement_changed"`，`details.current = {asset_id, placement}`）；目标非根路径且被另一活跃资产占用 → `conflict`（`reason = "placement_conflict"`，`details.current_asset_id`、`details.placement`）。目标路径等于当前路径为 `unchanged`/`would_unchanged`（不写审计/事件/outbox）。根路径 `/` 可被多个资产共享，不受唯一性限制；非根目标路径的父级命名空间按需隐式存在。
- `dry_run = true`：校验但不写；有变化时 `status = "would_move"`、`applied = false`、`changed = true`、`placement` 为将设置的位置；无变化 `unchanged`。同批后续条目看到前项模拟产生的目标路径占用与旧路径释放（§6.3）。正式执行有变化时更新 `assets.placement_path`、`updated_at`，写审计（`assets.move`，资源 `asset:<id>`，detail `{previous_placement, placement}`）、outbox `derived.metadata_stats`、事件 `asset.moved {asset_id, previous_placement, placement}` 并递增 `index_generation`（审计与事件中的位置字段为 `{"path": "..."}`）；不改变 `metadata_revision`、版本或集合成员。有意避免位置并发覆盖时调用方应携带 `expected_placement`；只改位置不产生新版本，但 `expected_placement` 冲突返回当前位置供重读。
- 结果 `MoveAssetsResult { dry_run, items: [{asset_id, ok, error?, applied, changed, status: "moved" | "would_move" | "unchanged" | "would_unchanged" | "failed", placement?}], success_count, failure_count, status }`；`placement` 为结果位置（失败时省略）。顶层 `status` 取 `succeeded`/`partial`/`failed`。
- 错误：`invalid_request`、`not_found`、`conflict`、`stale_version`、`capability_required`。

### 8.35 `assets.restore_version`

- 通道：data（需 `full_content_write`）或 admin；写命令，支持幂等键与 `dry_run`。
- 参数 `RestoreVersionParams { asset_id, expected_version, version_id, dry_run? }`。资产不存在/已清除 → `not_found`（`purged` 附 `asset_purged`）；回收站 `conflict`/`asset_not_active`；`expected_version` 不符 → `stale_version`；`version_id` 不属于该资产/不存在 → `not_found`。
- 行为：
  - 当前版本等于 `version_id` 时 `changed = false`，不创建版本，返回 `unchanged`/`would_unchanged`。
  - `dry_run = true` 且目标为历史版本：`status = "would_restore"`、`applied = false`、`changed = true`、`plan: PlannedVersion`（复制目标历史版本的文件引用、技术事实、FrameMap、Sequence 与默认序列摘要）；
  - 正式执行：创建新 `version_id`、`version_number = 旧最大 + 1`、`origin = "restore"`，完整复制指定历史版本的 FileRef/技术事实/FrameMap/Sequences/default_sequence/summary 与源 Blob（不写新 Blob），`asset_class` 按历史版本推导：帧资产由历史 FrameMap 决定，非帧版本优先取该版本内容 profile 的格式类别，缺失时按主文件 MIME/扩展名归类为 `timed_media`/`document`/`bundle`/`opaque` 等（不得把非帧版本降级为 `opaque`），更新 Asset 当前版本/类别/`updated_at`，按 §8.29 处理晋升标签换版失效并按 §7.1 清除基于旧版本的 AI 描述性字段（均写新修订并保留历史），写审计（`assets.restore_version`，detail 含 `previous_version_id`、`restored_from_version_id`、`version_id`、`version_number`）、outbox `derived.version_stats` 与 `derived.preview`、事件 `asset.version_created`（`origin = "restore"`，含 `restored_from_version_id`）并递增 `index_generation`。历史版本及其派生数据保持不变，新版本只服务当前检索/展示。
- 结果 `RestoreVersionResult { asset_id, dry_run, applied, changed, status: "restored" | "would_restore" | "unchanged" | "would_unchanged", previous_version_id, current_version_id, new_version_id?, version?, plan?, restored_from_version_id, warnings }`。正式恢复后 `new_version_id = current_version_id`。
- 错误：`stale_version`、`not_found`、`conflict`、`invalid_request`、`capability_required`。

### 8.36 受控上传会话：`admin.upload_session.*`

仅 admin 通道；`create`/`put`/`seal`/`cancel` 为写命令，支持幂等键与审计（`create`/`seal`/`cancel` 写审计，`put` 分块写入不逐块审计）；`list` 只读。所有时间使用 Core 业务时钟，过期会话与残留文件由维护周期和 `admin.maintenance.gc` 清理。上传文件仅存于库内暂存目录，不接受库目录内其他路径或任意本机路径；路径规范化规则同导入 `source`（`/` 分隔、不得绝对/`..`/盘符/反斜杠/NUL，≤1024 字符、段数 ≤64）。限制：单文件 ≤ 536,870,912 字节（512 MiB），单会话 ≤ 256 个文件且总大小 ≤ 536,870,912 字节；单次 `put` 解码后 ≤ 2,097,152 字节。

- `admin.upload_session.create`：参数 `{ session_id?, target_placement?: Placement, ttl_seconds?: u64 }`（`target_placement` 默认 `{"path":"/"}`，需符合 §7.1；`ttl_seconds` 默认 3600，范围 60–86400）。`session_id` 省略或为 `null` 时创建 admin 所有的上传会话（不绑定数据会话，供桌面端等 admin 通道导入使用）；提供时必须是存在且未撤销、未过期的数据会话（空字符串 `invalid_request` / `invalid_value`；不存在 `not_found`；撤销/过期 `conflict`，`reason = "session_not_active"`）。结果 `UploadSessionInfo { upload_id, session_id?, target_placement, status: "open", created_at, expires_at, sealed_at?, consumed_at?, files: [] }`；`session_id` 仅在绑定数据会话时出现，admin 所有会话省略该字段。
- `admin.upload_session.list`：参数 `{ session_id?, status? }`（`status` 取 `open`/`sealed`/`consumed`/`cancelled`）；结果 `{ sessions: UploadSessionInfo[] }` 按创建时间倒序，不返回已清理或已过期尚未清理的会话（过期会话在列表前按维护语义隐藏/清理）。提供 `session_id` 时只返回绑定该数据会话的会话；省略时同时包含绑定会话与 admin 所有的上传会话（admin 所有会话的 `UploadSessionInfo` 省略 `session_id`）。
- `admin.upload_session.put`：参数 `{ upload_id, path, offset: u64, data_base64: string }`。上传会话必须存在、`status = "open"` 且未过期（否则 `not_found` 或 `conflict`/`upload_not_open`、`upload_expired`）；`data_base64` 为标准 base64，解码后非空且 ≤2,097,152 字节（`invalid_request`）；`path` 合法且不得与目录冲突，同一路径为顺序追加；`offset` 必须等于该路径当前已接收字节数，否则 `conflict`（`reason = "upload_offset_mismatch"`，`details.expected_offset`）；追加后文件超限或会话超文件数/总字节限制为 `invalid_request`（`reason = "upload_file_too_large"` / `"upload_limit_exceeded"`）。结果 `UploadPutResult { upload_id, path, size_bytes, received_offset }`（`received_offset` 为本块写入后的累计字节数，等于 `size_bytes`）。稳定错误原因：`invalid_upload_path`、`upload_path_conflict`、`invalid_base64`、`invalid_value`、`chunk_too_large`、`upload_offset_mismatch`、`upload_file_too_large`、`upload_limit_exceeded`、`upload_file_changed`；写入在事务外完成、记录在短事务内更新；中断残留由会话取消/过期清理。
- `admin.upload_session.seal`：参数 `{ upload_id }`。要求会话存在且未过期：`open` 且至少有一个非空文件 → 逐文件流式计算 SHA-256 与大小，记录后标记 `sealed`、`sealed_at`；无文件 `invalid_request`（`reason = "upload_empty"`）；已 `sealed` 重复调用幂等返回当前信息且不重复审计；`consumed`/`cancelled` → `conflict`（`reason = "upload_not_open"`/`upload_consumed`）。结果 `UploadSessionInfo`（`files` 带 `sha256`）。审计 `admin.upload_session.seal`。
- `admin.upload_session.cancel`：参数 `{ upload_id }`。`open`/`sealed` → 标记 `cancelled`，事务提交后删除暂存目录并保留会话记录供查询/清理；`cancelled` 重复调用幂等返回；`consumed` → `conflict`（`reason = "upload_consumed"`）；不存在/已清理 → `not_found`。结果 `UploadSessionInfo`（状态 `cancelled`）。审计 `admin.upload_session.cancel` 含上传 ID、绑定会话（若有）与状态。
- 使用与一次性消耗：函数参数中的 `upload_id` 仅可引用 `sealed` 会话（见 §8.8、§8.12、§8.32）；data 通道只能使用绑定自身 `session_id` 的上传会话（admin 所有会话与绑定其他会话的上传会话返回 `not_found`），admin 通道可使用任意上传会话（绑定任意数据会话或 admin 所有）；导入 `commit` 或替换正式成功后会话变 `consumed`（并记录 `consumed_job_id` 或 `consumed_at`）；`dry_run` 不消耗。`consumed` 会话的暂存文件保留到关联导入任务终态（便于恢复/重试），随后由维护周期清理；`replace_content` 同步完成后即可清理。取消/过期/清理后再次引用统一 `not_found`（仍有记录的过期会话返回 `conflict`/`upload_expired` 或按维护清理后 `not_found`）。

### 8.37 保留策略与提前清除：`admin.retention.*`

- 仅 admin 通道。`admin.retention.get` / `set` / `purge`；`set` 与 `purge` 支持幂等键并写审计。
- `admin.retention.get`：参数 `{}`，结果 `RetentionPolicy { trash_retention_seconds: u64, updated_at? }`。默认 `604800`（7 天），`updated_at` 仅在管理员设置后出现。
- `admin.retention.set`：参数 `{ trash_retention_seconds: u64 }`，范围 `0..=31536000`（否则 `invalid_request`，`field = "trash_retention_seconds"`，`reason = "out_of_range"`）。写入设置并记录 `updated_at`；对所有 `lifecycle = "trashed"` 的资产按 `trashed_at_epoch + 新秒数` 重算 `purge_after` 与 `purge_after_epoch`（`trashed_at_epoch` 缺失的旧行用 `trashed_at` 解析后补齐），返回 `RetentionPolicy`。相同值重复设置幂等（不改 `updated_at`、不写审计）；实际变化时写审计 `admin.retention.set`（detail 含前后秒数与受影响资产数）。新期限可长于或短于原期限；缩短后已到期的资产会在后续保留任务或 `admin.maintenance.gc` 中被清除。
- `admin.retention.purge`：参数 `{ dry_run?: bool, items: [{asset_id, expected_version?}] }`（1–100 项）；管理员显式提前清除，允许 `active` 或 `trashed` 资产。逐项：不存在/已清除 → `not_found`（`purged` 附 `asset_purged`）；`expected_version` 不符 → `stale_version`；`dry_run = true` → `status = "would_purge"`、`applied = false`、`changed = true`、`lifecycle` 为当前状态；正式执行 → 标记 `lifecycle = "purged"`，清除回收站时间字段，删除集合成员关系（不产生元数据修订），写审计 `admin.retention.purge`（detail `{asset_id, previous_lifecycle, purge_after?}`）、outbox `derived.lifecycle_stats`、事件 `asset.purged`（含 `asset_id`、`reason = "admin_purge"`），递增 `index_generation`。事务提交后执行与 `admin.maintenance.gc` 相同的物理 GC（`min_age_seconds = 0`），仍按 §7.2 核对所有有效引用与保留条件后才删除 Blob 字节与元数据行。
- 结果 `PurgeBatchResult { dry_run, items: [{asset_id, ok, error?, applied, changed, status: "purged" | "would_purge" | "failed", lifecycle?}], success_count, failure_count, status }`；顶层 `status` 取 `succeeded`/`partial`/`failed`。

```json
{"protocol_version":"1","id":"r52","ok":true,"result":{"trash_retention_seconds":604800}}
```

```json
{"protocol_version":"1","id":"r53","ok":true,"result":{"dry_run":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"changed":true,"status":"purged","lifecycle":{"status":"purged"}}],"success_count":1,"failure_count":0,"status":"succeeded"}}
```

### 8.38 导出目标路径校验

输出根实体与会话输出授权已取消；`assets.export` 直接接收绝对目标父目录 `target_dir`。本节定义目标校验规则（供 §8.39）：

- `target_dir` 校验：必须是非空、绝对的现有目录；自身不能是符号链接；canonicalize 后仍为目录、不是文件系统根；与素材库目录、运行时目录之间不得存在任何双向包含关系（相等、位于其中或是其祖先均拒绝）。违反返回 `invalid_request`（`field = "target_dir"`）：路径缺失/非绝对/不存在 `not_absolute_or_missing`；非目录 `not_directory`；符号链接、根目录或与库/运行时重叠 `path_not_allowed`。Core 在提交与发布前各校验一次，不把目标视为长期配置实体。
- **`relative_dir` 规则**：省略时 Core 生成单段 `shiori-export-<delivery_id>`（`delivery_id` 为小写 UUID，长度 50 字符）。提供时：非空、≤ 256 字符、按 `/` 分隔为 1–16 段、每段 1–64 字符；禁止空段、`.`、`..`、反斜杠 `\`、NUL、ASCII 控制字符（`< 0x20` 或 `0x7F`）、冒号 `:`、Windows 盘符前缀、首尾 `/`；任何段不得以保留前缀 `.shiori-` 开头（暂存/内部目录保留，ASCII 大小写不敏感）；任何段不得以空格或点结尾；Windows 保留设备名（`CON`、`PRN`、`AUX`、`NUL`、`COM1`–`COM9`、`LPT1`–`LPT9`，ASCII 大小写不敏感，含带扩展名及尾随空格/点形式）拒绝。以上语法违反返回 `invalid_request`（`field = "relative_dir"`，`reason = "invalid_relative_dir"`）。
- **解析与安全校验**：从已规范化的 `target_dir` 逐段解析 `relative_dir`；目标现有父路径从 `target_dir` 开始逐段检查：每一段若存在必须是真实目录且不能是符号链接；父目录必须存在（缺失 `invalid_request`，`field = "relative_dir"`，`reason = "parent_not_found"`；非目录 `parent_not_directory`；任何现有组件为符号链接 `invalid_request`，`reason = "symlink_not_allowed"`）；解析或规范化后必须仍位于 `target_dir` 内且不经过父级逃逸，否则 `out_of_scope`（`details.reason = "target_outside_target_dir"`）。目标目录本身不得存在（含悬空符号链接）；存在返回 `conflict`（`details.reason = "target_exists"`）。父目录与目标路径最后一次检查在预检、任务开始、暂存前与发布前重复执行（目标父目录仍存在/未成符号链接、目标不存在，且不在库/运行时目录内；失败原因 `target_exists`、`target_changed`、`target_not_allowed`）。

### 8.39 受控导出：`assets.export`、交付记录与处理器

`assets.export` 通道 data（需 `read_only` 或更高档位）或 admin；写命令，支持幂等键；异步任务，返回 `queued`。导出不修改任何库内资产/版本；只增加交付记录、审计、outbox/index 代次事件。

**参数 `ExportParams`**：

| 字段 | 类型 | 说明 |
|---|---|---|
| `target_dir` | string | 必填；库与运行时目录之外的绝对现有目录；校验规则见 §8.38 |
| `relative_dir` | string? | 目标相对目录；省略生成 `shiori-export-<delivery_id>`；规则与校验见 §8.38 |
| `spec` | `ExportSpec`? | 处理规格；省略等价 `{ "mode": "frames", "format": "png" }` |
| `items` | `ExportItemRequest[]` | 1–100 项，每项 `{ asset_id, version_id? }`；逐项顺序即清单 `items[]` 顺序 |

`ExportSpec`：

```ts
{
  mode?: "frames" | "source_files" | "timed_frames"; // 默认 "frames"
  format?: "png";                     // 默认 "png"；v1 仅接受 "png"
  selection?: {
    scope?: "sequence" | "frames" | "all";
    sequence?: string;
    frame_keys?: string[];
  };
  timed?: TimedSamplingSpec;          // 仅 mode="timed_frames" 必填（§8.61）
}
```

- **版本与结果一致性（阶段 5.2B）**：时间媒体导出项继续绑定请求版本/源 Blob 摘要与 `timed_frames` 采样计划；输出帧、`pixel_sha256` 与清单中的目标/源时间戳来自同一不可变版本，替换内容产生的新版本使用独立派生缓存且不影响旧版本的显式导出/清单复核。
- `format` 省略或 `"png"`；其他值 `invalid_request`（`field = "spec.format"`，`reason = "unsupported_format"`）。`selection` 仅允许 `mode = "frames"`；`mode = "source_files"` 提供 `selection` 返回 `invalid_request`（`field = "spec.selection"`，`reason = "not_allowed_for_mode"`）。`mode` 为其他值 `invalid_request`（`field = "spec.mode"`，`reason = "invalid_value"`）。
- `mode = "timed_frames"`（阶段 5.2A）：`spec.timed` 必填且按 §8.61 校验；`spec.selection` 不允许（`field = "spec.selection"`，`reason = "not_allowed_for_mode"`）；非 `timed_media` 资产返回 `unsupported_type`（`details.reason = "unsupported_asset_class"`）；每项解析所选视频轨（省略 `track_id` 时取第一条视频轨）与共享采样计划，输出数为目标采样数（1–1024），计入总输出上限 4096。工具缺失/损坏/纯音频在预检返回 `unsupported_type`（`reason = "tool_missing"` / `"no_video_track"`）或 `invalid_request`（`reason = "invalid_timed_media"`）；未知轨道 `invalid_request`（`field = "timed.track_id"`，`reason = "track_not_found"`）。处理器固定为 `shiori-export-timed` v1，`tools` 记录实际 `ffmpeg`/`ffprobe` 版本；输出路径 `items/{index:04}/timed/frame-{o:04}.png`（`o` 为 0 起始目标采样序号），PNG 为旋转烘焙后的确定性无辅助块 PNG，逐帧校验尺寸与像素摘要；清单项含可选 `timed_frames`（§9.4），`frame_map.mode = "none"`、`sequences = []`，`outputs[].frame_key` 为目标槽位键 `s00`…，处理器 `params` 记录归一化 `timed` 计划。发布前复核资产活跃/当前版本（`bind_current`）、源 Blob SHA-256 与采样结果；取消或失败按既有全有或全无流程清理暂存且不发布半成品。
- 每项资产状态：不存在或已清除 `not_found`（已清除可带 `details.reason = "asset_purged"`）；资产处于 `trashed` 返回 `conflict`（`details.reason = "asset_not_active"`）；`version_id` 提供时必须存在且属于该资产，否则 `not_found`；省略时绑定提交时的当前版本（记为 `bind_current = true`），并记录冻结的 `version_id`。显式 `version_id` 可为历史或当前版本，内容不可变。
- 预检在提交事务前对全部条目执行，任一失败不创建任务/交付记录也不写幂等结果（返回请求级错误，`details` 可带 `item_index`、`asset_id`）：
  - `mode = "frames"`：按每项绑定的不可变版本解析选择。`selection.scope` 省略时：版本有序列则为 `sequence`，否则为 `all`。`scope = "sequence"`：`sequence` 省略时按默认序列规则（`default` 否则第一条）；不存在返回 `not_found`（`details.reason = "sequence_not_found"`）；版本无序列 `invalid_request`（`field = "spec.selection.scope"`，`reason = "sequence_not_available"`）；`frame_keys` 不允许（`reason = "field_not_allowed"`）；所选帧键为序列 `frames` 按首次出现去重的顺序（保留空帧；重复播放帧只输出一份）。`scope = "all"`：选择 FrameMap 全部槽位按 `index` 升序（含空槽）；`sequence`/`frame_keys` 不允许。`scope = "frames"`：`frame_keys` 必填、非空、不重复、每项为非空字符串且 ≤ 128 字符，最多 1024 个（`minItems`/去重/未知键：`invalid_request`，`field = "spec.selection.frame_keys"`，`reason = "empty_frame_keys"` / `"duplicate_frame_key"` / `"unknown_frame_key"`，details 带 `frame_key`；`sequence` 不允许）；顺序为请求给定顺序。任一选择产生超过 1024 个唯一帧 `invalid_request`（`reason = "item_frame_limit_exceeded"`，`max_frames = 1024`，`field` 为对应选择字段 `spec.selection.frame_keys` / `spec.selection.sequence` / `spec.selection.scope`）。
  - `mode = "source_files"`：输出为版本完整 `file_refs`（顺序与版本 `file_refs` 一致）；每项文件数计入输出数。模型文件包同样使用 `shiori-export-package` v1：按版本 `relative_path` 输出全部文件（主模型、贴图、图集、动作/表情等），保留角色/序号/MIME/哈希与 `source_format`（如 `spine_skeleton`/`live2d_model3`/`gltf_json`），缺失 `relative_path` 时使用 `name`；重新导入导出目录后解析统计、单元与确定性模型预览 PNG 哈希一致。全为 `image/png` 的版本保持既有 v1 行为（处理器 `shiori-export-frames` v1，路径 `items/{index:04}/source/file-{file_ref_index:04}.png`）；含非 PNG 文件（包括 JPEG/PSD 静态图）的版本使用处理器 `shiori-export-package` v1，按包内相对路径输出 `items/{index:04}/source/<relative_path>`（缺失 `relative_path` 时使用 `name`），保留角色/序号/MIME/哈希并在输出目录允许嵌套路径；重复路径失败。`mode = "frames"` 对非帧资产（`frame_map.mode = "none"`）返回 `unsupported_type`（`details.reason = "unsupported_asset_class"`，附 `asset_class`/`preview_method`）。
  - 限制：`items` 长度按 §6.3 批量上限 1–100；每项帧数 ≤ 1024；整个任务输出文件总数 ≤ 4096（`invalid_request`，`reason = "output_count_limit_exceeded"`，`max_outputs = 4096`）；单输出文件 ≤ 67,108,864 字节（64 MiB，`invalid_request`，`reason = "output_file_too_large"`，`max_bytes = 67108864`；`source_files` 可在预检判定，`frames` 编码后在任务内判定）；全部输出总字节 ≤ 536,870,912 字节（512 MiB，`reason = "export_total_bytes_limit_exceeded"`）。预检能确定的限制在提交前拒绝；编码后才能确定的限制在 Worker 阶段按项失败并触发全有或全无中止（见下）。
  - `target_dir`/`relative_dir` 校验与目标存在性按 §8.38；目标已存在或与已有 `target_path` 交付记录冲突返回 `conflict`（`details.reason = "target_exists"`）。幂等键检查先于目标存在性/文件系统校验（§6.1）。
  - processor：全 PNG 帧/stills 与全 PNG `source_files` 固定为内置 `{ "id": "shiori-export-frames", "version": "1" }`；非 PNG 包 `source_files` 为 `{ "id": "shiori-export-package", "version": "1", "params": {"format":"package","mode":"source_files"}, "tools"?: [{id,version}] }`（工具记录 profile 中实际可用外部工具版本）。清单 item 可选 `source_format: {format_id, format_version?, subtype?, parser_id, parser_version}` 记录内容格式与解析器身份；旧 PNG 清单不输出新增可选字段。
- **结果 `ExportSubmitResult`**：

```ts
{
  job_id: string;
  delivery_id: string;
  status: "queued";
  target_path: string;     // 库外交付目标的绝对目录路径（目标父目录 + relative_dir）
  processor: { id: string; version: string };
  items: [{
    index: u32;
    asset_id: string;
    version_id: string;
    asset_class: string;
    output_count: u32;      // 计划输出数：唯一选中帧数或 file_refs 数
    output_bytes?: u64;     // 仅 source_files 模式为文件字节之和；frames 省略
  }];
}
```

- **交付记录**：提交在短事务写入 `export_deliveries`（`status = "queued"`、`owner_kind`/`owner_session_id`、`target_path`、`processor_id`/`processor_version`、`item_count`、`output_count = 0`、`total_bytes = 0`；旧 schema 保留的 `root_id` 写空串、`target_relative_path` 写目标绝对路径以维持历史唯一约束，不对外暴露）与 `export_delivery_items`，同时持久化 `kind = "export_assets"` 的 queued 任务（管理员创建时 `owner = admin`、`library_visible = true`；数据会话创建时 `owner = session`、`library_visible = false`；`progress.total` 为 `items` 数），写审计 `assets.export`（资源 `delivery:<delivery_id>`，detail 含 `job_id`、`target_path`、`item_count`、`mode`、`selection`）。导出不改变库内权威资产/版本/索引，`index_generation` 不变。`job.updated` 事件按 §7.4 发出。
- **处理器 `shiori-export-frames` v1**：
  - `frames` 模式：每个唯一选中帧输出一张 straight-alpha RGBA8 PNG，尺寸为帧未裁边显示尺寸 `U`；`rotated`/`trim`/`source_size` 按 §9.3 烘焙到帧画布，`pivot` 仅写入清单；空帧输出全透明 RGBA8 画布（全 0 字节）；编码为无辅助块 PNG（仅 `IHDR`/`IDAT`/`IEND`，无时间戳/文本/其他 ancillary chunk），同一输入与处理器版本输出字节确定；帧画布 `pixel_sha256` 按 §9.3 计算。输出路径：`items/{index:04}/frames/f{zero_pad(o, w)}.png`，其中 `index` 为请求项下标（0 起始，4 位十进制），`o` 为该项唯一选中帧按首次出现顺序的 0 起始输出序号（`scope = "sequence"` 按序列播放首次出现去重；`all` 按槽位顺序；`frames` 按请求顺序），`n` 为该项输出文件数，`w = max(2, decimal_digits(n - 1))`（`n = 1` 时 `w = 2`，文件名 `f00.png`）。
  - `source_files` 模式：完整复制版本每个 `file_refs` 的 Blob 字节（不重编码、不重采样），保留角色/序号与哈希；输出路径 `items/{index:04}/source/file-{file_ref_index:04}.png`，`file_ref_index` 为版本 `file_refs` 顺序的 0 起始下标（固定 4 位十进制）。
  - Worker 只向任务专用派生目录写入候选产物与内部描述；不写目标目录。
  - 执行时限：内置导出处理器单任务执行时限为 300 秒（门槛见 §7.5 测试开关），按任务累计处理器执行耗时并在任务重试间保留已消耗时间（不因重试重新计时，暂存、重试退避与客户端等待不计入）；超时后停止处理，受影响条目失败为 `job_failed`（`details.reason = "processor_timeout"`，附 `item_index`、`asset_id`、`timeout_ms`），任务与交付以 `reason = "processor_timeout"` 失败、`aborted = true`，不发布任何目标文件或清单并清理任务派生/暂存目录；已完成条目的核对结果保留在 `items` 中。
- **清单与 Core 核对**：Core 不信任 Worker 生成的清单或元数据，按权威版本快照重建 `ExportManifest v1`（§9.4）并逐项核对：输出文件存在且为普通文件（非符号链接）、相对路径与布局预期一致、字节大小与 SHA-256 匹配；`frames` 模式解码 PNG 为 RGBA8 并核对尺寸等于 `display_size`、像素 `pixel_sha256` 等于权威帧摘要、PNG 不含 ancillary chunk；`source_files` 模式字节 SHA-256 等于版本 FileRef 的 `blob_sha256`。任一不符该项失败为 `invalid_request`（`details.reason = "output_verification_failed"`，附项下标、预期路径与字段）。
  - `manifest.params` 为规范化对象：`frames` 模式 `{"format":"png","mode":"frames","selection":{"scope":"sequence","sequence":"<解析后的序列名>"}}` 或 `{"scope":"all"}` 或 `{"scope":"frames","frame_keys":[...请求顺序]}`；`source_files` 模式 `{"format":"png","mode":"source_files"}`。对象键在清单字节中按 UTF-8 字节序排序。
  - `manifest.items` 顺序与请求 `items` 一致，每项内嵌 §9.4 完整的 `source`、`source_files`、`frame_map`、`sequences`、`processor`、`outputs`；`frame_map` 与 `sequences` 始终完整反映该版本（不因选择而缩减），帧/序列指纹与像素摘要按 §9.3/§9.4 计算。`outputs` 按项下标升序、项内输出顺序排列，每项 `index` 为跨全部项连续 `0..m-1` 的输出序号。每项输出字段：
    - `path`：上述相对路径；`mime = "image/png"`；`size_bytes`/`sha256` 为实际发布产物字节的大小与哈希。
    - `source_file`：`frames` 模式为该帧的 `{role, ordinal?}`（ordinal 为 0 时省略）；`source_files` 模式为该输出对应 FileRef 的 `{role, ordinal?}`。
    - `frame_key`：`frames` 模式必填，等于该输出对应的帧键；`source_files` 模式省略。
    - `sequence`/`position`：仅 `frames` 模式且 `selection.scope = "sequence"` 时提供，`sequence` 为解析后的序列名，`position` 为该帧键在该序列播放列表中的首个 0 起始位置；`scope = "all"`/`"frames"` 或 `source_files` 模式省略。
  - 清单字节规范化：UTF-8、对象键按 UTF-8 字节序升序、无多余空白、无末尾换行、数组保持所列顺序、数字为有限 IEEE-754 值的最短往返十进制表示（整数值不带 `.0`）；`manifest_sha256 = sha256(manifest.json 字节)`、`manifest_size_bytes = 字节数`。清单文件位于交付根 `manifest.json`，**不列入** `outputs`，且最后写入/发布作为完成标记。
- **Worker 结果**：`JobView.result = {"export_assets": ExportJobResult}`：

```ts
{
  delivery_id: string;
  target_path: string;
  manifest_sha256: string;
  manifest_size_bytes: u64;
  items: [{
    index: u32;
    asset_id: string;
    version_id: string;
    ok: bool;
    status: "succeeded" | "failed";
    output_count: u32;       // 成功项为实际核对通过的输出数；失败项为 0
    output_bytes: u64;       // 成功项为实际输出字节之和；失败项为 0
    error?: ApiError;
  }];
  success_count: u32;
  failure_count: u32;
  aborted: bool;
}
```

`aborted = true` 时 `manifest_sha256` 为空字符串、`manifest_size_bytes = 0`；`items` 保留已核对成功项的结果与失败项的 `error`。

- **全有或全无发布**：Worker 逐项生成/复制并核对；任一必需 item 失败（版本/资产状态或发布前检查失败、处理器失败、输出校验失败、限制超限、目标冲突等）令 `aborted = true`，不发布任何目标文件或 `manifest.json`；交付记录置 `failed`（`failed_at`、`error_json` 记录失败原因，`output_count = 0`、`total_bytes = 0`、清单字段为空），任务终态 `failed`（`error.code = "job_failed"`，`details.job_id` 与稳定 `reason`：逐项失败为 `item_failed`，处理器执行超时为 `processor_timeout`，发布前复核失败为 `session_revoked`/`session_expired`/`target_exists`/`target_changed`/`target_not_allowed`，崩溃恢复核对不一致为 `target_mismatch`，非预期异常为 `internal`），写审计 `assets.export.publish`（结果 error）与事件 `export.failed`。全部项成功且发布完成后 `aborted = false`，交付 `delivered`，任务 `succeeded`，`manifest_*`/`output_count`/`total_bytes` 为最终值，写审计 `assets.export.publish`（结果 ok，detail 含 `manifest_sha256`、`manifest_size_bytes`、`output_count`、`total_bytes`）与事件 `export.delivered`。任何情况下任务状态不使用 `partial`。
- **发布前复核与暂存**：
  1. Worker 产物核对通过后，Core 在内存/派生区构建最终清单字节并保存到交付记录（状态仍 `running`，写入 `manifest_schema = "shiori-export-manifest-v1"`、`manifest_sha256`、`manifest_size_bytes`、`manifest_json` 与逐项结果），随后在目标父目录内创建同文件系统暂存目录 `.shiori-export-<delivery_id>.tmp`（不得预先存在；若存在且不是自身残留按失败处理）。
  2. 将全部输出文件按相对路径复制到暂存目录，逐文件回读校验大小与 SHA-256 并 fsync；最后写入 `manifest.json` 并回读校验其规范字节与 `manifest_sha256`；fsync 暂存目录。
  3. 发布前重新校验：会话（若 `owner_kind = session`）必须仍 `active`（撤销/过期返回 `session_revoked`/`session_expired`）；目标父目录仍为真实目录、目标规范路径未变且不在素材库/运行时目录内、目标不存在。任一不满足则中止（不发布，清理暂存；失败原因写入任务 `error.details.reason`：`session_revoked`、`session_expired`、`target_exists`、`target_changed`、`target_not_allowed`），交付 `failed`。
  4. 以平台抽象的**原子不覆盖目录改名**将 `.shiori-export-<delivery_id>.tmp` 改名为目标目录（Linux `renameat2(RENAME_NOREPLACE)` 等价语义，Windows 不覆盖目标的原子移动；目标已存在时失败为 `target_exists`，绝不覆盖既有目录/文件）。成功后提交交付 `delivered`、审计、事件与任务结果；清理任务派生目录。
- **发布前状态复核的失败归属**：Worker 逐项处理时再次检查资产仍 `active`（`trashed` → 该项 `conflict`/`asset_not_active`；`purged`/不存在 → `not_found`）；仅对 `bind_current = true` 的项检查当前版本仍等于绑定版本，变化则该项失败 `stale_version`（`details.current` 含 `asset_id`、`current_version_id`、版本摘要）；显式 `version_id` 的不可变历史版本不受后续换版影响。
- **重试、恢复与崩溃窗口**：任务意外 I/O/内部失败按 §7.4 最多尝试 3 次。若重启/重试时目标不存在：清理残留 `.shiori-export-<delivery_id>.tmp`（仅当匹配本交付且目标不存在的前提下）与任务派生目录后重建。若目标已存在且交付记录为 `running`（即已保存 `manifest_sha256` 的交付中窗口）：Core 检查目标 `manifest.json` 的规范字节 SHA-256 等于记录值且 `outputs` 全部文件存在、大小与哈希匹配——一致则补记 `delivered`、写完成审计/事件与任务结果；不一致（含目标缺少清单、清单/产物哈希不符）将交付与任务置 `failed`（`details.reason = "target_mismatch"`），不修改既有目标目录。若目标在预检后已被其他进程创建而本交付尚无已保存清单：按 `target_exists` 失败且不触碰目标。成功/失败/取消后清理任务派生目录与暂存；`admin.maintenance.gc`/自动维护按 §7.2 清理过期/终态暂存（`GcResult.removed_export_staging?`）。
- **并发与幂等**：提交事务内按 `target_path` 再次检查冲突，保证同一目标不产生两条交付。并发同幂等键同参串行返回同一 `delivery_id`/`job_id`；同键异参 `conflict`（`idempotency_key_reused_with_different_params`）。
- **错误**：`invalid_request`（参数、选择、限制、`target_dir`/`relative_dir` 语法与安全校验）、`not_found`（资产/版本/序列）、`out_of_scope`（目标解析越出 `target_dir`）、`conflict`（资产非活跃、目标已存在、幂等异参）、`rate_limited`（批量/请求配额）、`internal`。逐项预检失败在提交前返回请求级错误并不建任务；导出不再因档位或输出根授权失败。

**交付记录查询**：

- `deliveries.list`：通道 data/admin；最低档位 `read_only`；只读。参数 `DeliveriesListParams { status?: "queued"|"running"|"delivered"|"failed", limit?: u32, cursor?: string }`；`limit` 默认 50，范围 1–200。结果 `DeliveriesListResult { deliveries: DeliverySummary[], next_cursor?, has_more }`。排序 `created_at` 降序、`delivery_id` 升序；游标不透明并绑定 `status`、`limit`，不匹配 `invalid_request`（`reason = "invalid_cursor"`）。可见性：admin 通道全部；data 会话仅自己创建（`owner_kind = "session"` 且 `owner_session_id` 为自己）或管理员创建且 `library_visible = true` 的交付；不可见与不存在统一 `not_found`（列表直接过滤，不泄露）。响应包含实际 `target_path`，不返回数据库行或库内路径。
- `DeliverySummary`：`delivery_id`、`job_id`、`status`、`target_path`、`manifest_schema?`、`manifest_sha256?`、`manifest_size_bytes?`、`processor: {id, version}`、`item_count`、`output_count`、`total_bytes`、`created_at`、`started_at?`、`delivered_at?`、`failed_at?`、`error?`（`ApiError`，失败时给出）。`manifest_schema`/`manifest_sha256`/`manifest_size_bytes` 仅在 `delivered` 时出现；`item_count` 为请求项数。
- `deliveries.get`：参数 `DeliveriesGetParams { delivery_id, include_manifest?: bool }`（默认 `false`）；结果 `DeliveryView { delivery: DeliverySummary, manifest_json?: string }`。`include_manifest = true` 且交付 `delivered` 时 `manifest_json` 为已发布 `manifest.json` 的规范 JSON 字符串（UTF-8、与 `manifest_sha256` 对应；未交付或失败时省略）；其他情况不返回清单。不可见/不存在统一 `not_found`（`details = {}`）。
- CLI：`shiori export create --items <JSON_OR_FILE> --target-dir DIR [--relative-dir PATH] [--spec <JSON_OR_FILE>] [--wait] [--idempotency-key KEY]`、`shiori export list [--status ...] [--limit N] [--cursor C]`、`shiori export get --delivery-id ID [--include-manifest]`。桌面端在任务/活动页展示交付状态与逐项结果，并在素材导出面板直接填写/选择目标目录。

### 8.40 另存为新资产：`assets.save_as`

通道 data（需 `full_content_write`）或 admin；显式命令，**不是** MCP 工具（工具面保持 20 个）；写命令，支持幂等键；异步任务，返回 `queued`。原资产及其所有版本、元数据、位置、生命周期保持不变；成功后资产数 +1。

非帧资产（`frame_map.mode = "none"`，如文档/压缩包/不透明）不支持另存为帧序列，返回 `unsupported_type`（`details = {reason: "unsupported_asset_class", asset_class, capability}`）；图集等帧资产继续按既有选择/实体化/派生关系路径另存。

**参数 `SaveAsParams`**：

| 字段 | 类型 | 说明 |
|---|---|---|
| `asset_id` | string | 必填；来源资产必须是 `active` |
| `version_id` | string? | 省略绑定提交时当前版本（`bind_current = true`）；提供时必须属于该资产（历史版本也允许，`bind_current = false`） |
| `selection` | `SaveAsSelection`? | 省略时默认规则见下 |
| `placement` | `Placement`? | 新资产初始位置，默认 `{"path":"/"}`；非根路径在活跃资产间唯一 |
| `metadata` | object? | 初始描述性元数据，仅 9 个字段；不得含 `relations`/`collections`/`tags_add` 等 |
| `delivery_id` | string? | 可选，记录来源交付；与 `delivery_item_index` 必须同时提供或同时省略 |
| `delivery_item_index` | u32? | 来源交付项下标（0 起始）；必须落在该交付 `items` 范围内 |

`SaveAsSelection`：

```ts
{
  scope?: "sequence" | "frames" | "all" | "timed";
  sequence?: string;
  frame_keys?: string[];
  timing?: {
    fps?: number;
    frame_durations_ms?: u32[];
    loop?: boolean;                 // timed 选择省略时默认 true
    pivot?: { x: i32; y: i32 };
  };
  timed?: TimedSamplingSpec;        // 仅 scope="timed" 必填（§8.61）
}
```

- **选择解析与默认规则**：
  - `selection` 省略或 `scope` 省略时：版本存在序列则为 `scope = "sequence"`（默认序列）；静态图/无序列则为 `scope = "all"`。
  - `scope = "sequence"`：`sequence` 省略按默认序列规则（`default` 否则第一条）；指定名称不存在 `not_found`（`details.reason = "sequence_not_found"`）；版本无序列 `invalid_request`（`field = "selection.scope"`，`reason = "sequence_not_available"`）。继承该序列的完整帧列表（**保留重复帧与空帧**）、`fps` 或 `frame_durations_ms`、`loop`、可选 `pivot`；`frame_keys` 与 `timing` 不允许（`invalid_request`，`reason = "field_not_allowed"`）。结果为单一序列，名称沿用所选序列名。
  - `scope = "frames"`：`frame_keys` 必填、非空、不重复、每项非空 ≤128 字符且存在于源版本 FrameMap（`empty_frame_keys` / `duplicate_frame_key` / `unknown_frame_key`），最多 1024；`sequence` 不允许。新序列帧列表按 `frame_keys` 请求顺序。`timing` 规则：若提供则必须且只能提供 `fps`（有限、`>0`、`≤1000`）或 `frame_durations_ms`（与 `frame_keys` 等长、每项 `>0`）之一，`loop` 必填，`pivot` 可选；若省略 `timing`，仅当源版本存在默认序列且该默认序列使用 `fps` 时继承其 `fps`、`loop` 与可选 `pivot`；否则 `invalid_request`（`field = "selection.timing"`，`reason = "timing_required"`）。新序列名为 `"default"`。
  - `scope = "all"`：`sequence`、`frame_keys`、`timing` 不允许。`frame_sequence` 版本输出全部 FrameMap 槽位（含空槽，保持原槽位顺序与帧键）及全部 Sequence（名称、帧列表含重复/空帧、计时、循环、pivot、`default_sequence` 全部保留）；`static_image` 版本输出单个 `single` 帧。此模式无单序列选择。
  - `scope = "timed"`（阶段 5.2A，仅绑定版本类别为 `timed_media` 的资产/历史版本）：`timed` 必填（§8.61，`timed.track_id` 省略取第一条视频轨，未知轨道返回 `invalid_request`、`field = "selection.timed.track_id"`、`reason = "track_not_found"`）；`sequence`/`frame_keys` 不允许；`timing` 可选，只允许 `fps`（有限、`>0`、`≤1000`，省略时默认取 `sample_rate_hz` 数值，例如 24/1 → 24）、`loop`（默认 true）与 `pivot`；`frame_durations_ms` 不允许。选择错误矩阵：`timed_media` 资产省略 `selection`/`scope` 或使用非 `timed` 选择（含省略 `scope` 但提供 `timed`）返回 `invalid_request`（`field = "selection.scope"`，`reason = "timed_selection_required"`）；非 `timed_media` 绑定版本使用 `scope = "timed"` 或在省略 `scope` 时提供 `timed` 返回 `invalid_request`（`field = "selection.scope"`，`reason = "timed_not_applicable"`）；非 `timed_media` 绑定版本显式非 `timed` 选择同时提供 `timed` 返回 `invalid_request`（`field = "selection.timed"`，`reason = "field_not_allowed"`）。定时另存与导出共用流式逐帧抽取、同一源帧复用已编码 PNG 及单任务 512 MiB 原始解码预算（§8.61，超限 `timed_decode_budget_exceeded`）。
  - 选择解析在提交时完成并存入任务/交付（冻结的源版本不可变），Worker 重新核对源版本与解析结果。
- **提交前预检**（任一失败不建任务、不写幂等结果）：来源资产不存在/已清除 `not_found`（已清除可带 `asset_purged`）；`trashed` `conflict`（`asset_not_active`）；`version_id` 不存在/不属于该资产 `not_found`；选择校验如上；`placement.path` 非法 `invalid_request`（`field = "placement.path"`，`reason = "invalid_placement_path"`），非根路径已被其他活跃资产占用 `conflict`（`reason = "placement_conflict"`，`details.current_asset_id`、`placement`）；`metadata` 仅允许 `title`、`summary`、`description`、`category`、`series`、`applicable_scenes`、`avoid_scenes`、`notes`、`tags`，出现 `relations`/`collections` 或其他只读/未知字段返回 `invalid_request`（`field`、`reason = "field_not_writable"`），类型/长度限制同 §8.11（`tags` 归一化与 trim 同 §7.1）；`delivery_id`/`delivery_item_index` 只出现一个返回 `invalid_request`（`missing_field`），交付不存在或对调用者不可见 `not_found`（可见性规则同 §8.39），交付状态非 `delivered` 返回 `conflict`（`details.reason = "delivery_not_delivered"`），下标越界 `invalid_request`（`field = "delivery_item_index"`，`reason = "out_of_range"`），该交付项记录的 `asset_id`/`version_id` 与本次绑定的来源资产/版本不一致返回 `invalid_request`（`field = "delivery_item_index"`，`reason = "delivery_item_mismatch"`）。
- **结果与任务**：提交结果 `SaveAsSubmitResult { job_id, status: "queued" }`。任务 `kind = "save_as"`，管理员创建时 `owner = admin`、`library_visible = true`，数据会话创建时 `owner = session`、`library_visible = false`；`progress.total = 1`；任务结果 `JobView.result = {"save_as": SaveAsJobResult}`：

```ts
{
  asset_id: string;
  version_id: string;
  asset_class: "static_image" | "frame_sequence";
  source_asset_id: string;
  source_version_id: string;
  frame_count: u32;             // 新版本 FrameMap 槽位数
  file_count: u32;              // 新版本 file_refs 数
  created_blob_count: u32;      // 新写入的 Blob 数（已存在同内容 Blob 不计）
  total_bytes: u64;             // 新版本全部文件字节之和
}
```

- **Worker 行为**：
  1. 重新核对来源资产仍 `active`（`trashed` → 任务失败 `job_failed` `details.reason = "asset_not_active"`；`purged`/不存在 → `details.reason = "asset_purged"`/`"not_found"`）、绑定版本仍存在；仅当 `bind_current = true` 且当前版本已变化时任务失败（`details.reason = "stale_version"`，附 `details.current = {asset_id, current_version_id, version}`）。显式历史版本 `bind_current = false` 不因换版失败。位置冲突在创建事务前复核（`placement_conflict`）。
  2. 按选择与源版本生成每帧独立 PNG 文件：每帧画布为 straight-alpha RGBA8、尺寸为未裁边显示尺寸 `U`（§9.3；`rotated`/`trim`/`source_size` 烘焙；空帧全透明）；PNG 无辅助块、同一输入与处理器版本字节确定。帧内像素 `pixel_sha256` 与 §9.3 一致。逐文件走现有 Blob 暂存、校验、原子重命名流程（§7.2），相同字节复用既有 Blob；`created_blob_count` 只计新写入的 Blob。技术事实按每个新文件的实际解码像素重新计算（`source_width`/`source_height` 等于 `U`，`has_alpha_channel = true`，`transparent_pixel_count`/`is_fully_opaque` 按像素；版本级技术事实取 `primary` 文件）。
  3. 构造新资产与新版本（`version_number = 1`，`origin = "import"`，`created_by` 为调用者）：
     - timed 选择（阶段 5.2A）：Worker 按绑定源版本的不可变源 Blob 重新探测/重扫并重抽全部目标帧；生成 `asset_class = "frame_sequence"` 新资产，FrameMap `mode = "files"`，槽位 `f00`…（0 起始，全幅等于抽取画布尺寸），每帧一个无损 PNG FileRef（第 0 个 `primary` `frame-0000.png`，其余 `attachment` 顺序 ordinal，全部 `mime = "image/png"`、无辅助块确定性字节）；Sequence 名为 `"default"`，帧列表为全部新槽位，`fps = timing.fps`（默认采样率数值，可显式 12 等）、`loop` 按请求、可选 `pivot`；`derivation.selection` 记录 `scope = "timed"`、完整采样计划、逐帧目标时刻/实际源 PTS/源帧键/解码序/像素摘要/输出尺寸；`asset_derivations.processor_id = "shiori-save-as-timed"`、`version = "1"`，`params` 记录抽取器与工具实际版本。提供 `delivery_id`/`delivery_item_index` 时，提交核对交付清单为同一 timed 采样计划/目标槽位，Worker 从不可变源 Blob 重抽并逐帧核对源帧映射与像素摘要（不信任目标目录文件），不一致在提交返回 `invalid_request`（`field = "delivery_item_index"`，`reason = "delivery_timed_mismatch"`）或任务失败 `job_failed`（`details.reason = "delivery_verification_failed"`）。
     - 结果为静态单帧（`scope = "all"` 且源版本为 `static_image`）时：`asset_class = "static_image"`，FrameMap `mode = "single"`、唯一槽位 `f00`（完整图），无 Sequence；`file_refs` 仅一个 `primary` 文件，名称 `frame-0000.png`，`mime = "image/png"`。
     - 其余结果为 `asset_class = "frame_sequence"`，FrameMap `mode = "files"`：唯一选中帧键按首次出现顺序作为新槽位（保留源帧键；`scope = "sequence"` 为所选序列中首次出现的唯一帧键；`scope = "all"` 为全部原槽位顺序；`scope = "frames"` 为请求顺序）。每个槽位对应一个独立 PNG FileRef：第 0 个槽位使用 `role = "primary"`（ordinal 0），其余使用 `role = "attachment"`，ordinal 为 0 起始顺序分配（槽位 i ≥ 1 对应 attachment ordinal `i - 1`）；文件显示名 `frame-{i:04}.png`（i 为 0 起始槽位序号）。每帧 `rect = {x:0, y:0, width:U.width, height:U.height}`（等于对应文件尺寸），`empty` 沿用源帧的 `empty`，`pivot` 若源帧有则保留，`rotated`/`trim`/`source_size` 省略（已烘焙进 PNG）。FileRef 顺序为 `primary` 在前，其余按槽位顺序。
     - Sequence：`scope = "sequence"` 仅包含所选序列（名称、完整播放列表含重复/空帧、计时、循环、pivot 均继承，`default_sequence` 为该序列名）；`scope = "frames"` 仅包含名为 `"default"` 的序列（帧列表 = 请求 `frame_keys`，计时按解析后的 timing，`default_sequence = "default"`）；`scope = "all"` 保留源版本全部序列及其播放语义，`default_sequence` 沿用源版本规则。禁止空序列；空帧可被序列引用。
     - `FileRef.technical_facts` 与版本级 `technical_facts` 按每个新文件实际 PNG 计算。
  4. 元数据与来源：`metadata_revision = 1`，修订历史含修订 1 条目（source 为调用者来源：AI 会话 `ai`/`unreviewed`，人类会话 `human`/`accepted`，admin `admin`/`accepted`；`based_on_version_id = new_version_id`；`changes` 按固定字段顺序列出提供字段，可为空数组）。`metadata.fields` 只含提供的字段；`relations` 始终包含 `{kind: "derived_from", asset_id: source_asset_id}`（按关系排序规则保存；若源资产与调用者提供元数据无关，不重复）；`tags` 按 §7.1 归一化。`field_sources.relations` 记录调用者来源（同上规则）；未提供且非派生的字段无来源。写入 `asset_derivations`：`child_asset_id = new_asset_id`、`source_asset_id`、`source_version_id`（绑定的不可变版本）、`selection_json`（规范化选择：`scope`、解析后的 `sequence?`、`frame_keys?`（scope frames）、解析后的 `timing?`（scope sequence/frames；all 省略））、`processor_id = "shiori-save-as"`、`processor_version = "1"`、`params_json = {"format":"png"}`、可选 `source_delivery_id`/`source_delivery_item_index`、`created_at`。不修改源资产或其元数据/关系。
  5. 权威事务（全部或回滚）：创建 Asset、初始 Version/FileRef/技术事实/FrameMap/Sequence/summary、元数据修订 1/历史/字段来源、`derived_from` 关系、`asset_derivations`、任务条目结果、审计 `assets.save_as.commit`（资源 `asset:<new_asset_id>`，detail 含 `job_id`、`source_asset_id`、`source_version_id`、`version_id`、`selection`、`frame_count`、`file_count`、`created_blob_count`、`source_delivery_id?`/`source_delivery_item_index?`）、outbox（`derived.version_stats`、`derived.preview`、`derived.metadata_stats`）、事件 `asset.created`（含 `asset_id`、`version_id`、`asset_class`、`source_asset_id`、`source_version_id`）并递增 `index_generation`。事务提交前若位置被其他活跃资产占用则失败 `placement_conflict`。失败不创建资产/版本/关系，遗留孤立 Blob 由 GC 清理；重复/重试通过任务条目结果与 Blob 幂等只创建一次。
  - 提交审计 `assets.save_as`（资源 `asset:<source_asset_id>`，detail 含 `job_id`、`source_version_id`、`selection`、`placement`、`has_metadata`）；提交阶段记录幂等结果，重试同键同参返回同一 `job_id`（即使任务已终态）。
  - 错误（提交阶段请求级）：`invalid_request`、`not_found`、`conflict`（`asset_not_active`/`placement_conflict`/`delivery_not_delivered`）、`capability_required`、`rate_limited`。任务失败：`job_failed`，`details` 含 `job_id` 与 `reason`（`stale_version`、`asset_not_active`、`asset_purged`、`not_found`、`placement_conflict`、`delivery_verification_failed`、`timed_plan_mismatch`、`tool_missing`、`no_video_track`、`invalid_timed_media`、`internal`）。
- CLI：`shiori asset save-as --asset-id ID [--version-id VID] [--selection <JSON_OR_FILE>] [--placement PATH] [--metadata <JSON_OR_FILE>] [--delivery-id ID --delivery-item-index N] [--wait] [--idempotency-key KEY]`。桌面整理页与导出后入口可发起另存并展示来源关系/derivation。

- **版本隔离（阶段 5.2B）**：定时另存始终从未变更的源版本/Blob 重抽并绑定 `derived_from`、`asset_derivations` 与逐帧映射；绑定交付清单时以源版本与清单摘要为真源而非目标目录文件；替换源视频/音频产生新版本后，新版本及其派生使用独立缓存/单元，旧版本显式读取保持可用但旧派生物不参与当前版本检索、预览缓存或相似结果。

### 8.41 人工审批：`approval.request`、`admin.approval.*` 与策略

审批用于超出自动授权或策略阈值的操作：提档、受限字段写入、超过阈值的批量删除与提前物理清除。审批绑定请求者主体、动作、规范化参数、目标与当前状态预览摘要；**AI/数据会话只能提交请求或依赖拒绝时返回的 `approval_id`，不能批准、执行或撤销**；所有 `admin.approval.*` 仅 admin 通道可用，data 通道调用返回 `capability_required`（`details.required_channel = "admin"`）。管理员直接调用对应 `admin.*` 方法保留人类最高权限，但同样强制写审计。

**策略**：`settings` 键 `approval_policy`（schema v14 默认写入）：

```json
{"bulk_delete_threshold":10,"approval_ttl_seconds":3600,"restricted_field_approval":true,"max_pending_per_session":20}
```

- `admin.approval.policy.get`：参数 `{}`，结果 `ApprovalPolicy {bulk_delete_threshold, approval_ttl_seconds, restricted_field_approval, max_pending_per_session, updated_at?}`。
- `admin.approval.policy.set`：参数 `{bulk_delete_threshold?, approval_ttl_seconds?, restricted_field_approval?, max_pending_per_session?}`（省略字段保持当前值；`bulk_delete_threshold` 0–1000 整数；`approval_ttl_seconds` 60–86400；`max_pending_per_session` 1–100；越界/非法 `invalid_request`，`field` 指出字段，`reason = "out_of_range"`/`"invalid_type"`）。结果同 `ApprovalPolicy`；相同值重复设置幂等（不改 `updated_at`、不追加审计）；有变化时写 `updated_at`、审计 `admin.approval.policy.set`（detail 前后值）并支持幂等键。仅 admin。

**请求方法 `approval.request`**：通道 data/admin；最低档位 `read_only`（按动作校验实际权限与参数）；写命令，支持幂等键与 `dry_run` 不允许（提供即 `invalid_request`）。参数 `ApprovalRequestParams { action, params, target_session_id? }`。返回 `ApprovalView`（新建或复用的 pending 审批）。动作与适用身份：

| 动作 `action` | 可请求通道/身份 | 规范化 `params` | `preview` 快照 | 执行方式 |
|---|---|---|---|---|
| `session.set_tier` | data（仅自身会话、仅提档）或 admin | `{session_id, tier}`（`tier` 必须严格高于当前档位） | `{session_id, status, current_tier, requested_tier}`，要求会话 `active` | `admin.approval.execute` → `admin.session.set_tier` |
| `admin.retention.purge` | 仅 admin | `{items:[{asset_id, expected_version?}]}`（1–100，`dry_run` 不允许） | `{items:[{asset_id, lifecycle, current_version_id?}]}`（按请求中唯一资产首次出现顺序，`lifecycle` 为 `active`/`trashed`） | `admin.approval.execute` → `admin.retention.purge` |
| `assets.trash` | data（需 `full_content_write`）；admin 请求返回 `approval_not_required` | `{items:[{asset_id, expected_version?}]}`（原始顺序保留，允许重复；`dry_run` 不允许） | `{planned_changes, items:[{asset_id, state, current_version_id?}]}`（唯一资产首次出现顺序；`state` 为 `active`/`trashed`/`purged`/`missing`） | 绑定请求重发 `assets.trash`（带 `approval_id`），成功后同事务 consume |
| `assets.update_metadata` | data（需 `metadata_write`）；admin 请求返回 `approval_not_required` | 单项 `{items:[{asset_id, expected_metadata_revision, expected_version?, mode, patch}]}`（`mode` 默认 `merge`；省略 `dry_run`/`atomic`） | 见下：资产版本/修订/生命周期与受限字段策略 | 绑定请求重发 `assets.update_metadata`（带 `approval_id`），成功后同事务 consume |
| `assets.revert_metadata` | data（需 `metadata_write`）；admin 请求返回 `approval_not_required` | 单项 `{items:[{asset_id, expected_metadata_revision, to_revision, fields?}]}`（`fields` 按固定字段顺序规范化） | 同上 | 绑定请求重发 `assets.revert_metadata`（带 `approval_id`），成功后同事务 consume |
| `assets.merge_metadata` | data（需 `metadata_write`）；admin 请求返回 `approval_not_required` | `{asset_id, base_revision, expected_revision, patch, choices?}`（补丁与 `choices` 按 §8.69 校验；省略 `dry_run`/`approval_id`） | 同上（资产版本/修订/生命周期与补丁触及字段的字段策略；修订或策略变化导致预览不匹配） | 绑定请求重发 `assets.merge_metadata`（带 `approval_id`），成功后同事务 consume |

- 认证/权限与动作参数不满足时返回对应错误：管理员专属动作由 data 通道请求返回 `capability_required`（`details.required_channel = "admin"`，附 `action`）；档位不足按 §4 返回 `capability_required`；`session_id` 非自身（data 请求者）返回 `out_of_scope`（`details.reason = "target_session_mismatch"`）；`target_session_id` 若提供：会话动作必须等于 `params.session_id`，其他动作不允许，违反返回 `invalid_request`（`field = "target_session_id"`，`reason = "invalid_value"`/`"field_not_allowed"`）；其他参数校验复用对应动作方法的规则与错误码（`assets.update_metadata`/`revert_metadata`/`merge_metadata` 需通过补丁/回退/合并参数校验且确认补丁触及字段确有对请求者受限的字段，否则 `invalid_request`/`approval_not_required`；`assets.trash` 需按当前状态模拟后 `planned_changes > bulk_delete_threshold`，否则 `approval_not_required`；`admin.retention.purge` 逐项预检存在且 `expected_version` 匹配，否则返回对应错误）。`approval.request` 不接受 `approval_id` 或 `dry_run` 字段。
- **摘要算法**：
  - 规范化 JSON 使用 §9.4 字节规则（对象键按 UTF-8 字节序、无多余空白、数字最短往返、整数无 `.0`、数组保序）。`normalized_params` 先按对应方法校验并填入默认值（如 `assets.update_metadata` 的 `mode` 缺省规范化为 `"merge"`；`assets.revert_metadata` 的 `fields` 省略时保持省略、提供时去重并按固定字段顺序排列；`assets.trash` 保留请求项顺序与重复项；），且不包含 `dry_run`/`atomic`/`approval_id` 字段。
  - `payload_digest = sha256_hex("shiori-approval-payload-v1\n" + action + "\n" + canonical_json(normalized_params))`（UTF-8 字符串连接后计算 SHA-256，小写十六进制）。
  - `preview_digest = sha256_hex("shiori-approval-preview-v1\n" + action + "\n" + canonical_json(preview_snapshot))`。
  - 各动作 `preview_snapshot` 精确字段：
    - `session.set_tier`：`{session_id, status, current_tier, requested_tier}`（`status` 为会话当前状态，请求要求 `active`）。
    - `admin.retention.purge`：`{items:[{asset_id, lifecycle, current_version_id?}]}`，按请求中唯一 `asset_id` 首次出现顺序；`current_version_id` 仅当资产存在时出现；生命周期与当前版本任何变化都会改变摘要。
    - `assets.trash`：`{planned_changes, items:[{asset_id, state, current_version_id?}]}`；`items` 按请求中唯一 `asset_id` 首次出现顺序，`state` 为 `active`/`trashed`/`purged`/`missing`；`planned_changes` 为按请求顺序模拟（含 `expected_version` 前置条件与重复条目）后实际会由 `active` 转 `trashed` 的唯一资产数。
    - `assets.update_metadata`：`{asset_id, current_version_id, metadata_revision, lifecycle, field_policies:[{field, mode, allowed_kinds}]}`；`field_policies` 按固定描述性字段顺序列出该单项补丁触及的字段（`tags_add`/`tags_remove` 归入 `tags`，`relations_add`/`relations_remove` 归入 `relations`）；`lifecycle` 必须为 `active`。
    - `assets.revert_metadata`：`{asset_id, current_version_id, metadata_revision, lifecycle, field_policies:[{field, mode, allowed_kinds}]}`；`field_policies` 对 `fields` 提供时列出这些字段，省略时列出全部 10 个描述性字段，均按固定字段顺序。
- **创建/复用与上限**：同请求者（`requester_kind`/`requester_session_id`/`requester_principal_id` 相同）+ `action` + `target_session_id`（空视为相同）+ `payload_digest` 存在未过期 `pending` 审批时，复用原 `approval_id` 返回当前视图（不新建、不追加事件/审计，不消耗新额度）。否则创建 `pending`：`created_at = now`、`expires_at = now + approval_ttl_seconds`、`expires_epoch`、`params_json` 为规范化参数、`payload_digest`、`preview_digest`。请求者已有未过期 `pending` 审批数达到 `max_pending_per_session` 时返回 `conflict`（`details.reason = "approval_pending_limit"`，`max_pending = N`），不创建。创建时写审计 `approval.request`（资源 `approval:<approval_id>`，detail 含 `action`、`payload_digest`、`preview_digest`、`expires_at`）与事件 `approval.requested {approval_id, action, expires_at}`。`ApprovalView` 字段：`approval_id`、`action`、`status`、`requester {kind: "ai"|"human"|"admin", principal_id, session_id?}`、`target_session_id?`、`params`（规范化对象）、`payload_digest`、`preview_digest`、`created_at`、`expires_at`、`decided_at?`、`decided_by?`、`decision_reason?`、`executed_at?`、`execution_result?`、`execution_error?`、`revoked_at?`、`revoked_reason?`。
- **状态机与过期**：`pending → approved | denied | expired | revoked`；`approved → consumed | expired | revoked`；`denied`/`expired`/`revoked`/`consumed` 为终态。`pending`/`approved` 在业务时钟 `now >= expires_epoch` 时视为过期：任何审批方法（`approval.request`、`admin.approval.*`）处理前以及后台维护周期把过期行惰性持久化为 `expired`，写审计 `approval.expire`（系统主体，detail 含 `approval_id`、原状态）与事件 `approval.expired {approval_id, action}`；已过期审批不可批准/执行/撤销。
- **`admin.approval.list`**：仅 admin；只读。参数 `{status?, action?, session_id?, limit?, cursor?}`；`limit` 默认 50，范围 1–200；`session_id` 匹配 `requester.session.session_id` 或 `target_session_id`；游标绑定过滤条件与 `limit`；结果 `{approvals: ApprovalSummary[], next_cursor?, has_more}`，按 `created_at` 降序、`approval_id` 升序。`ApprovalSummary` 含 `ApprovalView` 除 `params`/`execution_result`/`execution_error` 外的摘要字段与 `payload_digest`、`preview_digest`。
- **`admin.approval.get`**：仅 admin；参数 `{approval_id}`，结果 `ApprovalView`；未知 `not_found`；读取前惰性过期。
- **`admin.approval.decide`**：仅 admin；写命令，支持幂等键。参数 `{approval_id, decision: "approve"|"deny", reason?}`（`reason` ≤ 512 字符）。仅 `pending` 且未过期可决定：`pending` 已过期先持久化 `expired` 并返回 `conflict`（`details.reason = "approval_expired"`）；`approve` → `approved`，`deny` → `denied`，写 `decided_at`、`decided_by`（admin 主体）、`decision_reason`，审计 `admin.approval.decide`（资源 `approval:<id>`，detail 含 decision/status/reason）与事件 `approval.decided {approval_id, action, decision, status, decided_at}`；返回 `ApprovalView`。重复同决定：已 `approved` 且决定 `approve` 或已 `denied` 且决定 `deny` 幂等返回当前视图（不追加审计/事件、不改时间）；`approved`/`denied` 上的相反决定返回 `conflict`（`details.reason = "approval_already_decided"`，`details.status` 为当前状态）；`revoked`/`expired`/`consumed` 返回 `conflict`（`details.reason = "approval_not_approved"`；其中 `expired` 用 `approval_expired`，均附 `details.status`）。
- **`admin.approval.execute`**：仅 admin；写命令，支持幂等键（标准信封 `idempotency_key`，§6.1）；参数 `{approval_id}`。仅 `approved` 且未过期、未撤销可执行；先惰性过期并返回 `conflict`（`approval_expired`）如已过期。状态不符：`pending` → `conflict`/`approval_pending`；`denied`/`revoked`/`consumed` → `conflict`/`approval_not_approved`（`details.status`）；未知 `not_found`。仅适用于执行方式为 `admin.approval.execute` 的动作（`session.set_tier`、`admin.retention.purge`）；其他动作返回 `invalid_request`（`details.reason = "action_not_executable"`）。执行前按当前状态重算 `preview_snapshot` 与 `preview_digest`：不一致返回 `conflict`（`details.reason = "approval_preview_mismatch"`），审批保持 `approved` 并记录 `execution_error_json`（本次错误），不执行动作。重查目标会话状态/档位（`session.set_tier` 要求目标会话仍 `active` 且当前档位仍低于请求档位）以及 `admin.retention.purge` 逐项生命周期/版本前置。通过后在同一权威事务执行对应动作，成功时：审批置 `consumed`、`executed_at`、`execution_result_json = result`、清空 `execution_error_json`；写**动作自身审计**（命令为对应方法，如 `admin.session.set_tier`、`admin.retention.purge`，resource 与 detail 沿用该方法并额外包含 `approval_id`）与事件 `approval.executed {approval_id, action, executed_at}` 及动作事件；返回 `ApprovalExecuteResult { approval_id, action, status: "consumed", executed_at, result }`，其中 `result` 分别为动作方法结果（`SessionResult` 或 `PurgeBatchResult`）。不额外写 `admin.approval.execute` 审计行。动作执行失败（非预览不匹配，如路径失效、并发重名、内部错误）：保持 `approved`，写入 `execution_error_json`（完整 `ApiError`），返回该动作错误；可修复后重试或由管理员撤销。重复执行：同幂等键同参重放返回原成功结果；无幂等键或异键对已 `consumed` 返回 `conflict`（`details.reason = "approval_not_approved"`，`details.status = "consumed"`），不重复执行动作。
- **`admin.approval.revoke`**：仅 admin；写命令，支持幂等键。参数 `{approval_id, reason?}`（reason ≤ 512 字符）。`pending`/`approved` 且未过期 → `revoked`，写 `revoked_at`、`revoked_reason`、审计 `admin.approval.revoke`（资源 `approval:<id>`，detail 含 reason）与事件 `approval.revoked {approval_id, action, revoked_at}`；返回 `ApprovalView`。已 `revoked` 重复撤销幂等返回当前视图（不追加审计/事件）；已 `expired`（含惰性过期）返回 `conflict`/`approval_expired`；`consumed`/`denied` 返回 `conflict`/`approval_not_approved`（`details.status`）；未知 `not_found`。
- **拒绝时的自动审批集成**：
  - **提档**：data 会话调用方法因档位不足被拒（`capability_required`，`required_tier` 高于当前档位且非 admin 专属方法）时，在保留 `required_tier`、`present_tier`、`method` 的基础上追加 `reason = "approval_required"`、`approval_required = true`、`approval_action = "session.set_tier"`、`approval_id`、`expires_at`；Core 自动创建/复用 `session.set_tier` 到 `required_tier` 的审批（绑定请求会话；参数规范化同表）。若已有未过期匹配审批复用；若 pending 上限已满或无法创建，则不创建且不附 `approval_id`/`expires_at`，附 `approval_required = true`、`approval_unavailable = "max_pending"`。管理员批准后调用 `admin.approval.execute` 使档位生效，调用者重发原请求。
  - **受限字段**：见 §8.11/§8.25/§8.69：`out_of_scope`/`field_restricted` 保持原 `field`/`fields`/`allowed_kinds`，非 `dry_run` 且 `restricted_field_approval = true` 时对失败条目自动创建/复用单项审批（`assets.update_metadata`、`assets.revert_metadata` 或 `assets.merge_metadata`，规范化参数为仅含该条目的单项请求；合并命令即使值无变化、只要补丁触及受限字段也受同一策略与审批约束），在条目 `error.details`（合并为顶层 `error.details`）追加 `approval_required = true`、`approval_action`、`approval_id`、`expires_at`；`dry_run` 或策略关闭不创建、不追加。上限满时附 `approval_required = true` 与 `approval_unavailable = "max_pending"`。
  - **批量删除**：见 §8.13。`dry_run = true` 正常返回逐项结果，当 `planned_changes > bulk_delete_threshold` 时顶层追加 `approval_required = true`、`approval_action = "assets.trash"`、`policy = "bulk_delete_threshold"`、`threshold`、`planned_changes`、`preview_digest`（不创建审批、无 `approval_id`/`expires_at`）。`dry_run = false` 且 `planned_changes > threshold`、无有效 `approval_id` 时返回请求级 `out_of_scope`：`details = {reason: "approval_required", policy: "bulk_delete_threshold", threshold, planned_changes, approval_action: "assets.trash", approval_id, expires_at, preview_digest}`，不写任何生命周期变化；同时创建/复用 pending 审批（上限满时无 `approval_id`/`expires_at` 并附 `approval_unavailable = "max_pending"`）。
  - **批准后重试（绑定请求动作）**：`assets.trash`、`assets.update_metadata`、`assets.revert_metadata`、`assets.merge_metadata` 的请求携带 `approval_id` 时，Core 先解析审批：
    - 审批不存在或不属于当前请求者（data 会话要求 `requester_session_id`、`requester_principal_id` 与主体一致；admin 通道要求 admin 请求者）→ `not_found`（`details = {}`），不泄露存在性。
    - 动作不匹配请求方法或规范化参数与 `payload_digest` 不一致（请求必须与审批保存的单项/批量参数完全一致，忽略 `approval_id` 字段本身；`dry_run` 必须为 false/省略）→ `conflict`（`details.reason = "approval_payload_mismatch"`）。因此审批只放行绑定的单个动作/单项/批量参数，额外或修改的条目一律拒绝；携带 `approval_id` 的 `assets.update_metadata`/`revert_metadata` 请求必须为单项。
    - `pending` → `conflict`/`approval_pending`；`expired`（含惰性过期）→ `conflict`/`approval_expired`；`denied`/`revoked`/`consumed` → `conflict`/`approval_not_approved`（`details.status`）。
    - 仅 `approved` 且未过期：按当前状态重算 `preview_digest`，不一致 → `conflict`/`approval_preview_mismatch`，不做任何修改，审批保持 `approved`。
    - 通过后按原方法执行（阈值或受限字段限制对绑定项放行，其余检查照常）；顶层请求成功（`ok = true`，含逐项全部失败/部分成功的成功信封）时在同一权威事务把审批置 `consumed`、写 `executed_at`、`execution_result_json`（`{status, success_count, failure_count}`）、写事件 `approval.executed`，并在原命令审计 detail 中包含 `approval_id`；请求因其他错误被拒绝时不消耗审批。
  - **管理员直接调用**：admin 通道直接调用 `admin.session.set_tier`、`admin.retention.purge`、`assets.trash`、`assets.update_metadata` 等不受自动审批阈值与字段策略限制（但字段策略对 data 通道；admin 直接执行仍写审计）。批量删除阈值与受限字段审批仅约束 data 通道。
- CLI：`shiori approval request --action ACTION --params <JSON_OR_FILE> [--target-session ID] [--idempotency-key KEY]`、`shiori approval list [--status ...] [--action ...] [--session ID] [--limit N] [--cursor C]`、`shiori approval get --approval-id ID`、`shiori approval decide --approval-id ID --decision approve|deny [--reason TEXT] [--idempotency-key KEY]`、`shiori approval execute --approval-id ID [--idempotency-key KEY]`、`shiori approval revoke --approval-id ID [--reason TEXT] [--idempotency-key KEY]`、`shiori approval policy get`、`shiori approval policy set [--bulk-delete-threshold N] [--approval-ttl-seconds N] [--restricted-field-approval true|false] [--max-pending-per-session N] [--idempotency-key KEY]`。桌面端新增审批页（待处理/已决定/已执行/已撤销/已过期，查看动作、参数、预览摘要、决定/执行/撤销）与管理策略设置；需管理员通道。
- 审计命令汇总：`approval.request`、`approval.expire`、`admin.approval.policy.set`、`admin.approval.decide`、`admin.approval.revoke`，以及执行/重试时带 `approval_id` 的动作审计（`admin.session.set_tier`、`admin.retention.purge`、`assets.trash`、`assets.update_metadata`、`assets.revert_metadata`、`assets.merge_metadata`）。事件：`approval.requested`、`approval.decided`、`approval.executed`、`approval.revoked`、`approval.expired`。

### 8.42 备份与恢复：`admin.backup.create` / `verify` / `restore`

仅 admin 通道；`create`/`restore` 为写命令，支持幂等键（标准信封 `idempotency_key`，§6.1）与审计；`verify` 只读。备份是自包含目录，可离线迁移/复制；恢复在运行中的 Core 上把备份恢复到全新目标路径，不替换当前服务中的库；要使用恢复后的库，停止当前 Core 后以 `--library <target>` 启动（CLI `shiori core stop` / `start`）。备份/恢复不包含派生层、临时文件或任何秘密值。

**备份目录布局**：

```text
<backup>/
  backup.json          # 规范化清单，最后写入
  catalog.db           # SQLite 在线一致性快照
  library.json         # 库元数据副本
  blobs/ab/cd/<sha256> # 未 purged 资产引用的全部 Blob（前缀分层）
```

`backup.json`（`schema = "shiori-backup-manifest-v1"`）为规范化 JSON 对象（§9.4 字节规则）：

```ts
{
  schema: "shiori-backup-manifest-v1";
  backup_id: string;              // 小写 UUID，生成于本次备份
  created_at: string;             // RFC 3339 UTC
  library_id: string;
  library_schema_version: u32;    // 备份时库 schema
  catalog_sha256: string;
  library_meta_sha256: string;
  blobs: [{ sha256: string; size_bytes: u64 }]; // 按 sha256 升序
  counts: {
    assets: u64;
    versions: u64;
    file_refs: u64;
    blobs: u64;
    blob_bytes: u64;
  };
  excludes: ["backups", "core.lock", "derived", "tmp"];
}
```

`snapshot_sha256 = sha256(backup.json 字节)`（清单自身不内嵌该值）。`counts.assets`/`versions`/`file_refs` 为备份目录中 `catalog.db` 的对应表行数；`blobs`/`blob_bytes` 为实际写入的 Blob 文件数与字节总数。Blob 集合包含所有生命周期为 `active` 或 `trashed` 的资产（所有版本）的 `FileRef` 所引用的唯一 Blob；`purged` 资产不要求 Blob。

- `admin.backup.create`：参数 `{destination}`；结果 `BackupInfo`：

```ts
{
  backup_id: string;
  path: string;                 // 目标绝对路径
  created_at: string;
  library_id: string;
  library_schema_version: u32;
  snapshot_sha256: string;
  catalog_sha256: string;
  library_meta_sha256: string;
  blob_count: u64;
  blob_bytes: u64;
}
```

  - `destination` 必须是绝对路径、目标**全新不存在**、父目录存在可写；路径各段须通过可移植校验（拒绝 Windows 保留设备名及扩展名/尾随空格点形式、段尾空格/点、ASCII 大小写不敏感的 `.shiori-` 保留前缀；否则 `invalid_request`，`field = "destination"`，`reason = "path_not_allowed"`）；`destination` 与库目录/运行时目录不得有任何双向包含关系（同 §8.38 路径校验；违反 `invalid_request`，`field = "destination"`，`reason = "path_not_allowed"`；父目录缺失 `parent_not_found`；不可写 `not_writable`；目标已存在 `conflict`，`details.reason = "backup_destination_exists"`）；拒绝文件系统根。幂等键检查先于文件系统校验（同键同参重放即使目标随后被移走仍返回原 `BackupInfo`）。
  - 快照一致性：使用 SQLite 在线备份/等价一致性快照得到 `catalog.db`；读取 `library.json`。在枚举快照中的 Blob 集合后立即对快照引用的全部 Blob 实施过程内保护，直到备份完成或失败；期间保留策略/`admin.retention.purge` 的物理清除与 GC 不得删除受保护 Blob（可先提交权威 `purged`，物理删除延迟到保护结束）。复制每个 Blob 时核对其大小与 SHA-256；源 Blob 缺失或哈希/大小不符、数据库/快照写入失败等取消备份：删除暂存目录、不留目标目录。
  - 写入顺序：在目标父目录内创建同文件系统暂存目录（如 `.shiori-backup-<backup_id>.tmp`）及同前缀伴随标记文件（`.shiori-backup-<backup_id>.stage`，由创建进程持有排他文件锁，内容为本实现写入的版本/操作/标识/时间），写入 `catalog.db`、`library.json`、`blobs/...`（逐文件校验并 fsync），最后写入规范化 `backup.json` 并 fsync；fsync 暂存目录后以原子不覆盖 rename 改名为 `destination`，提交权威记录后删除标记文件。暂存清理只删除名称严格匹配 `<prefix><uuid>.tmp`、带有效匹配标记且标记文件锁可取得（原进程已退出）的自有残留，不删除无标记、未知命名、其他进程活跃持锁或其他用户的同前缀目录；失败/崩溃遗留由下次重试或过期清理处理。不复制 `derived/`、`tmp/`、`backups/`、`core.lock`，也不包含库外运行时目录、令牌、会话密钥、provider 凭据或本机配置。
  - 写审计 `admin.backup.create`（资源 `backup:<backup_id>`，detail 含 `path`、`snapshot_sha256`、`blob_count`、`blob_bytes`、`library_schema_version`）。不写事件（备份不属于库内权威变更）；不修改当前库权威数据或索引代次（崩溃恢复用的临时待记账设置随后续权威事务清理）。
  - 失败/中断：暂存目录残留按上述标记/锁规则由重试/维护清理；目标不存在时重试重建；原子 rename 后若响应未发送，Core 在当前库临时保存待记账发布记录（幂等键/参数哈希、目标、内容哈希、伴随标记与 `BackupInfo` 结果），同幂等键同参重试时校验目标内容与标记确属本次发布后补写审计与幂等结果并清理标记；目标已存在但标记/内容身份不匹配（含用户预先存在的同名目标）返回 `conflict`/`backup_destination_exists`，不认领。
- `admin.backup.verify`：参数 `{path}`；只读，不写审计或文件。`path` 必须为存在的目录（不存在 `not_found`；非目录/不可读 `invalid_request`，`field = "path"`，`reason = "not_directory"`/`"not_readable"`）。结果 `BackupVerifyResult { valid: bool, backup_id?, library_id?, library_schema_version?, snapshot_sha256?, blob_count?, issues: BackupIssue[] }`，`BackupIssue { code, detail? }`。校验：`backup.json` 存在、可解析、`schema = "shiori-backup-manifest-v1"`、字节为规范化 JSON（`manifest_not_canonical`）、字段类型与必填完整；`snapshot_sha256` 返回实际 `sha256(backup.json 字节)`；`catalog_sha256`/`library_meta_sha256` 与文件匹配；`library.json` 合法且 `library_id`/`schema_version` 与清单一致；清单 `blobs` 按 sha 升序、路径安全（`blobs/<aa>/<bb>/<sha256>`，无符号链接/额外路径）、文件存在且大小与 SHA-256 匹配、`counts` 与实际一致；以只读方式打开 `catalog.db` 做 `PRAGMA integrity_check` 与 `PRAGMA foreign_key_check`、确认 schema 版本不高于当前支持（高于则 `schema_newer_than_supported`），确认当前支持 schema 的核心表 `assets`/`asset_versions`/`version_file_refs` 存在（仅空 schema v1 备份可缺省），schema ≥ v15 时还须存在 `candidate_sets`/`candidate_items`/`job_history`，schema ≥ v16 时还须存在 `analysis_index_heads` 及 `analysis_providers.deployment`/`local_capabilities_json`/`shared_image_text_space`、`analysis_units.provider_pinned`、`analysis_usage.external`、`analysis_outbound_log.external`；schema ≥ v17 时还须存在 `asset_rights`（全部权利列）、`asset_rights_history`（含 `batch_id`）与 `access_rules`（全部范围/字段/集合列）；schema ≥ v18 时还须存在 `asset_classes`（全部列与 7 个必需类别行）、`content_profiles`（全部列）、`content_units`（全部列）与 `version_file_refs.relative_path`、`search_documents.content_json`；schema ≥ v19 时还须存在 `timed_tracks`（全部列）、`media_frames`（全部列）、`media_checkpoints`（全部列）与 `content_units.track_id`/`start_ms`/`end_ms`，schema ≥ v22 时还须存在 `transfer_receipts`（全部列）且行方向/状态配对、摘要/详情/时间戳合法，schema ≥ v23 时还须存在 `conflict_decisions`（全部列）且行必填字段、`kind` 枚举、RFC3339 `created_at`、`choices_json`（对象数组或 `choices` 为对象数组的对象）、`actor_json`/`detail_json`（JSON 对象）合法，缺失/外键孤儿报 `catalog_integrity_failed`/`foreign_key_violation`/`reference_integrity_failed` 而非跳过；核对非 `purged` 资产引用 Blob 均在清单内且版本/文件引用一致。稳定 `issues[].code` 包括：`manifest_missing`、`manifest_unreadable`、`manifest_invalid_json`、`manifest_schema_unsupported`、`manifest_not_canonical`、`catalog_missing`、`catalog_sha256_mismatch`、`library_meta_missing`、`library_meta_sha256_mismatch`、`library_meta_mismatch`、`blob_missing`、`blob_size_mismatch`、`blob_sha256_mismatch`、`blob_list_mismatch`、`count_mismatch`、`catalog_integrity_failed`、`foreign_key_violation`、`schema_newer_than_supported`、`reference_integrity_failed`。`valid = true` 当且仅当 `issues` 为空；无法解析清单时 `backup_id` 等未知字段省略。验证不修改备份。
- `admin.backup.restore`：参数 `{backup_path, target_path, expected_snapshot_sha256?}`；结果 `RestoreResult`：

```ts
{
  library_id: string;
  library_path: string;
  library_schema_version: u32;
  backup_id: string;
  snapshot_sha256: string;
  blobs_verified: u64;
  sessions_revoked: u64;
  derived_cleared: bool;
  rebuild_required: bool;
  requires_session_reissue: bool;
  warnings: string[];
}
```

  - `backup_path` 存在且通过 `verify`（缺失 `not_found`；无效 `invalid_request`，`field = "backup_path"`，`reason = "backup_invalid"`：路径不可读/非目录时 `details.issues = []`，校验阶段失败时 `details.issues` 为问题码字符串数组且 `details.issue_details` 为 `BackupIssue[]`（含可选 `detail`），校验后复制阶段竞态失败时 `details.issues` 为单元素 `BackupIssue[]`）；提供 `expected_snapshot_sha256` 时必须等于实际 `snapshot_sha256`，否则 `invalid_request`（`field = "expected_snapshot_sha256"`，`reason = "snapshot_sha256_mismatch"`，`details.actual`）。备份 `library_schema_version` 高于当前支持的 schema 返回 `invalid_request`（`field = "backup_path"`，`reason = "backup_schema_too_new"`）；低于当前 schema 时在暂存库内执行向前迁移（同 §1 单事务/失败整体回滚语义，不额外创建库内迁移备份），并更新恢复库的 `library.json` schema。
  - `target_path` 校验：绝对路径；路径各段须通过与 `destination` 相同的可移植校验（保留设备名/尾随空格点/`.shiori-` 前缀拒绝，`invalid_request`，`field = "target_path"`，`reason = "invalid_path"`）；目标必须**全新不存在**；父目录存在可写；现有父路径组件与目标本身不得为符号链接（`invalid_request`，`field = "target_path"`，`reason = "symlink_not_allowed"`/`"parent_not_found"`/`"not_writable"`/`"invalid_path"`）；拒绝文件系统根；`target_path` 与当前库目录、运行时目录、`backup_path` 之间不得有任何双向包含关系（`path_not_allowed`）；目标已存在返回 `conflict`（`details.reason = "target_exists"`）。同幂等键同参重放返回原结果（记录在当前 Core 当前库的幂等表中），即使目标随后存在；同键异参 `conflict`。
  - 恢复流程：恢复保留备份中的 `library_id` 不变，不合并当前服务的库，也不支持多库合并；在 `target_path` 父目录创建同文件系统暂存目录（`.shiori-restore-<uuid>.tmp`）及同前缀伴随标记文件（`.shiori-restore-<uuid>.stage`，创建进程持有排他锁）；复制/解包备份并校验清单规范字节、`snapshot_sha256`（若提供）、文件大小/哈希/路径安全、Blob 完整性；备份 schema 低于当前支持版本时先在该暂存库上执行向前迁移并更新其 `library.json`；随后运行 `verify` 同级完整性与一致性校验并补充（在迁移后的暂存库上）：SQLite 外键、迁移后版本、每个非 `purged` 资产的 `current_version_id` 存在且属于该资产、版本 `version_number` 连续/唯一、`version_file_refs` 指向的 Blob 在备份清单与暂存目录中存在、FrameMap 帧键唯一且引用的 `(source_file, ordinal)` 存在、帧矩形在对应文件边界内、Sequence 引用的帧键存在且计时合法、`metadata_revision` 与修订历史连续（最新历史修订等于 `metadata_revision`）、`asset_relations` 目标存在、`asset_derivations` 的子/来源资产与来源版本存在、交付记录目标路径唯一/状态一致（含 schema v14 旧唯一约束兼容）、`tag_promotion_tags` 归属一致。任一校验失败清理暂存并返回 `invalid_request`（`field = "backup_path"`，`reason = "backup_inconsistent"`，`details.issue` 为稳定原因：`catalog_integrity_failed`、`foreign_key_violation`、`reference_integrity_failed` 或 `migration_failed`，`details.detail?` 附可读细节），不改动当前库或目标。
  - 恢复后处理（仅对暂存恢复库）：
    - 撤销所有未撤销会话：`sessions.status = "revoked"`、记录 `revoked_at`；保留会话行与 `scope` 历史；旧会话 token 失效且不能刷新，需重新打开自动只读会话或由管理员重新签发（`requires_session_reissue = true`）；`sessions_revoked` 为本次撤销数。同时把 `pending`/`approved` 审批置为 `revoked`（`revoked_reason = "library_restored"`），避免旧审批跨恢复执行。
    - 清空幂等记录表（`idempotency` 相关行），避免跨恢复重放旧响应；保留 `asset_rights`、`asset_rights_history`、`access_rules` 权威行、`conflict_decisions` 决定记录、事件与审计及 `settings.access_generation`（不因恢复清空）。
    - 删除派生/搜索/分析运行数据与会话候选集：`derived_outputs`、`search_documents`、`search_documents_reconcile` 重建标记（置为 `true`）、`analysis_units`、`analysis_results`、`analysis_vectors`、`candidate_sets`/`candidate_items`（会话已撤销，候选集不再有效）、库内 `derived/` 全部内容、`tmp/`、`upload_sessions`/`upload_files` 及暂存文件、`import_drafts` 及草稿预览；保留权威内容（资产/版本/元数据/集合/关系/派生来源/交付/审批历史/导入根）、`transfer_receipts` 回执、审计、事件、分析配置（settings/providers/policies）、用量与出域日志。清空未确认 outbox；删除暂存库内 `backups/` 旧备份内容并创建空的 `derived/`、`tmp/`、`backups/`。`derived_cleared = true`、`rebuild_required = true`。
    - 把恢复库中 `queued`/`running` 的任何任务（含导入、分析、导出、另存）标记为终态 `failed`，`error_json = {"code":"job_failed","message":"job interrupted by library restore","retryable":false,"details":{"job_id":"…","reason":"library_restored"}}`、`finished_at = now`，其 pending `job_items` 标记失败；对应的 `export_deliveries` `queued`/`running` 记录标记 `failed`（`error_json` 同 `library_restored`，`failed_at = now`）。目标父目录内尚未发布的 `.shiori-export-*.tmp` 不由恢复操作删除。
    - 清空恢复库内容派生表（`content_profiles`、`content_units`、`timed_tracks`、`media_frames`、`media_checkpoints`）与检索文档，并在 `settings` 标记搜索索引与派生重建（`search_documents_reconcile = true`；版本特征协调器按缺失派生输出重建；预览按 §5.4 按需/重建）；恢复后 `content.*` 查询按权威文件包懒重建 profile/units，`previews.timed`/`content.inspect` 按权威视频包懒重建轨道与帧表（`content.inspect/units/preview` 可用），索引重建会修复缺失内容派生并重建检索文档；搜索协调器在重建搜索文档前于数据库锁外修复缺失内容 profile/units，`assets.search` 与 `facets.list` 在加载快照前同样锁外修复，因此恢复后直接检索即可得到 `content_locations`、`model_*` 过滤与 facet，无需先调用 `content.inspect`。递增恢复库 `event_stream_epoch`（从快照值加一，用于客户端识别事件流重置并重读视图）与 `index_generation`；写入恢复审计 `admin.backup.restore`（资源 `library:<library_id>`，detail 含 `backup_id`、`snapshot_sha256`、`blobs_verified`、`sessions_revoked`、`derived_cleared`、`rebuild_required`、`previous_schema_version`、`library_schema_version`）与事件 `library.restored {library_id, backup_id, snapshot_sha256}`。保留恢复库内原审计/事件与 `event_seq` 连续性。
    - `blobs_verified` 为实际校验通过的 Blob 数；`warnings` 为稳定可读警告（`backup contains purged assets`；恢复时迁移了 schema 则为 `library schema migrated from v{from} to v{to}`）。恢复不改变当前运行 Core 服务的库，也不自动切换；`target_path` 完成原子不覆盖 rename 后返回。
  - 失败/中断：暂存目录残留按本节标记/锁规则由重试/维护清理；目标不存在时重试重建；原子 rename 后若响应未发送，Core 在当前库临时保存待记账发布记录（幂等键/参数哈希、目标、内容哈希、标记与结果），重试同幂等键同参时先校验目标内容与伴随标记确属本次发布，再补写审计与幂等结果并清理标记；目标不存在时清理待记账记录后重建；目标已存在但标记/内容身份不匹配（含用户预先存在的同名目标）返回 `conflict`/`target_exists`，不认领。同幂等键同参成功重放返回原结果（幂等记录在当前库），即使目标随后存在；同键异参 `conflict`。
- CLI：`shiori backup create --destination DIR [--idempotency-key KEY]`（兼容别名 `--dest`）、`shiori backup verify --path DIR`、`shiori backup restore --backup-path DIR --target-path DIR [--expected-snapshot-sha256 HEX] [--idempotency-key KEY]`（兼容别名 `--from`、`--to`、`--expected-sha256`）；输出 JSON 与稳定文本摘要，不打印备份无关秘密。

### 8.43 索引重建：`admin.maintenance.rebuild_index`

仅 admin；写命令，支持幂等键与审计；参数 `RebuildIndexParams { scope?: "all" | "search" }`（默认 `"all"`，其他值 `invalid_request`，`field = "scope"`，`reason = "invalid_value"`）。若 `derived_paused = true` 返回 `conflict`（`details.reason = "derived_paused"`）；否则若 `index_paused = true` 返回 `conflict`（`details.reason = "index_paused"`），不清理任何数据。

- 行为（事务内完成权威派生元数据清理与入队，文件删除在事务外/提交后执行并计入结果）：
- 两种 scope 都：清空 `search_documents`（删除全部词法/派生文档行）；清空 `derived_outputs`（version_stats/preview 等派生输出记录）；删除 outbox 中旧的派生任务（未确认与已确认的派生 outbox 行）；删除派生预览缓存文件与派生向量缓存文件（预览 `pv_*` 及媒体帧/波形/试听缓存文件计入 `removed_preview_files`，不触碰草稿预览 `dpv_*` 与源文件包/Blob）；为每个 `active` 资产的当前版本各入队 `derived.version_stats` 与 `derived.preview` 重建任务；设置 `settings.search_documents_reconcile = "true"`（由后台搜索协调器重建搜索文档）；递增 `index_generation`。
  - `scope = "all"` 额外清空 `analysis_units`、`analysis_results`、`analysis_vectors`（含库内派生向量存储），保留 `analysis_settings`、`analysis_providers`、`analysis_policies`、`analysis_usage`、`analysis_outbound_log`；同时清理派生的时间媒体分析单元（`transcript_segment`/`ocr_frame` 内容单元，保留可重建的源侧载字幕 cue）、`media_index_state`、`media_checkpoints` 与 `media_frames`，由后台 `repair_missing_media_index` 为活跃时间媒体重新入队媒体索引并重建轨道帧、字幕/OCR/转写单元与向量；`scope = "search"` 保留分析单元/结果/向量与媒体索引状态（仅重建搜索文档与派生输出/预览/特征）。
  - 计数：`cleared_search_documents`、`cleared_derived_outputs`、`cleared_outbox_entries`、`removed_preview_files`、`cleared_analysis_units`、`cleared_analysis_results`、`cleared_analysis_vectors`（后三项 scope=search 时为 0）、`scheduled_version_stats`、`scheduled_previews`、`search_documents_reconcile: true`、`index_generation`（递增后的值）。
  - 实际重建由现有 worker/outbox 消费者与搜索协调器异步完成；`search_documents_reconcile` 清除由协调器完成。写审计 `admin.maintenance.rebuild_index`（资源 `maintenance:index`，detail 含 `scope` 与计数）。不清除上传会话、导入草稿、交付记录、审批或凭证；不修改资产/版本/元数据权威行。
- 错误：`invalid_request`、`conflict`（`derived_paused`/`index_paused`）、`capability_required`、`unauthenticated`。
- CLI：`shiori maintenance rebuild-index [--scope all|search] [--wait] [--timeout-seconds N] [--idempotency-key KEY]`；`--wait` 轮询 `admin.jobs.diagnose`，直到 outbox 无未确认项、`search_documents_reconcile = false` 且没有排队/进行中的派生相关任务（默认超时 60 秒），超时退出码 1。派生相关任务指 `kind` 为 `derived` 或以 `derived_` / `derived.` 开头的非终态任务；当前已注册的 `import_commit`、`analysis_batch`、`export_assets`、`save_as` 不属于派生相关任务（派生重建由 outbox 完成并由 `outbox.pending` 覆盖），不阻塞 `--wait`。

```json
{"protocol_version":"1","id":"r54","ok":true,"result":{"scope":"all","cleared_search_documents":4,"cleared_derived_outputs":8,"cleared_outbox_entries":3,"removed_preview_files":12,"cleared_analysis_units":5,"cleared_analysis_results":2,"cleared_analysis_vectors":2,"scheduled_version_stats":4,"scheduled_previews":4,"search_documents_reconcile":true,"index_generation":8}}
```

### 8.44 任务诊断：`admin.jobs.diagnose`

仅 admin；只读；不写审计或状态。参数 `DiagnoseJobsParams { job_id?, stale_after_seconds?, limit? }`：`stale_after_seconds` 默认 300，范围 1–86400；`limit` 默认 50，范围 1–200；越界 `invalid_request`。`job_id` 提供时只返回该任务（未知 `not_found`，`details = {}`），可包含终态任务；省略时列出全部非终态（`queued`/`running`）任务，按 `created_at` 升序、`job_id` 升序，最多 `limit` 条并如实给出 `jobs_truncated`。

结果 `JobDiagnoseResult`：

```ts
{
  server: {
    server_version: string;
    library_id: string;
    library_schema_version: u32;
    started_at: string;
    derived_paused: bool;
    index_paused: bool;
    index_generation: u64;
  };
  queues: [{                       // 非终态任务按 kind/status 汇总；count>0 才出现，按 kind、status 排序
    kind: string;
    status: "queued" | "running";
    count: u32;
    oldest_age_seconds: u64;
  }];
  outbox: { pending: u64; oldest_age_seconds: u64 };
  reconcile: { search_documents_reconcile: bool };
  registered_kinds: string[];      // 已注册 runner 的 job kind，按字典序
  jobs_truncated: bool;
  jobs: [{
    job_id: string;
    kind: string;
    status: string;
    created_at: string;
    started_at?: string;
    finished_at?: string;
    age_seconds: u64;              // 非终态：running 从 started_at、queued 从 created_at 起算；终态：finished_at - created_at
    stale: bool;                   // 非终态且 age_seconds >= stale_after_seconds
    attempts: u32;
    pending_items: u32;            // job_items.status = pending 的数量
    progress: { completed: u32; total: u32 };
    error_reason?: string;         // job.error_json.details.reason（若有）
  }];
  findings: [{ code: string; count: u32 }]; // count>0 才出现；按代码字典序
}
```

- 时间由 Core 业务时钟计算（受可控测试时钟影响）。`findings` 稳定代码：`stuck_running`（`running` 且 `stale` 的任务数）、`queued_no_runner`（`queued` 且 `kind` 不在 `registered_kinds` 的任务数）、`retrying`（非终态且 `attempts > 1` 的任务数）、`derived_paused`（`server.derived_paused` 为真时 count=1）、`index_paused`（`server.index_paused` 为真时 count=1）、`outbox_backlog`（`outbox.pending > 0` 且 `outbox.oldest_age_seconds >= stale_after_seconds` 时 count=pending）、`reconcile_pending`（`search_documents_reconcile` 为真时 count=1）。
- 错误：`invalid_request`、`not_found`、`capability_required`、`unauthenticated`。
- CLI：`shiori job diagnose [--job-id ID] [--stale-after-seconds N] [--limit N]`。

```json
{"protocol_version":"1","id":"r55","ok":true,"result":{"server":{"server_version":"0.1.0","library_id":"018f4c2a-0000-7000-8000-0000000000ff","library_schema_version":20,"started_at":"2026-12-19T10:00:00Z","derived_paused":false,"index_paused":false,"index_generation":8},"queues":[{"kind":"export_assets","status":"running","count":1,"oldest_age_seconds":420}],"outbox":{"pending":0,"oldest_age_seconds":0},"reconcile":{"search_documents_reconcile":false},"registered_kinds":["analysis_batch","export_assets","import_commit","media_index","save_as"],"jobs_truncated":false,"jobs":[{"job_id":"018f4c2a-0000-7000-8000-0000000000ee","kind":"export_assets","status":"running","created_at":"2026-12-19T10:00:00Z","started_at":"2026-12-19T10:00:01Z","age_seconds":420,"stale":true,"attempts":1,"pending_items":1,"progress":{"completed":0,"total":2}}],"findings":[{"code":"stuck_running","count":1}]}}
```

### 8.45 回收站列表：`admin.trash.list`

仅 admin 通道；只读；不写审计、事件或权威状态。

- 参数 `TrashListParams { limit?: u32, cursor?: string }`：`limit` 默认 50，范围 1–100（越界 `invalid_request`，`field = "limit"`，`reason = "out_of_range"`）；`cursor` 为不透明游标，非法/被篡改或未绑定当前 `limit` 返回 `invalid_request`（`field = "cursor"`，`reason = "invalid_cursor"`），非字符串返回 `invalid_request`（`field = "cursor"`，`reason = "invalid_type"`）。
- 筛选与排序：仅返回 `lifecycle = "trashed"` 的资产，排除 `active` 与 `purged`；按 `purge_after` 升序、`asset_id` 升序确定性排序。
- 结果 `TrashListResult { items: TrashListItem[], total: u64, has_more: bool, next_cursor?: string }`：`TrashListItem { asset_id, version_id, asset_class, title?, trashed_at, purge_after, placement: Placement }`；`version_id` 为资产当前版本，`title` 为权威元数据标题（缺失时省略），`trashed_at`/`purge_after` 为 RFC 3339；`placement` 为资产当前位置 `{path}`。`total` 为全部 `trashed` 资产数量（不受分页影响）；`has_more` 为真时提供绑定本库、`limit` 与偏移的签名 `next_cursor`。
- 错误：`invalid_request`、`capability_required`（data 通道）、`unauthenticated`。

```json
{"protocol_version":"1","id":"r56","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","asset_class":"static_image","title":"Draft","trashed_at":"2026-12-17T10:00:00Z","purge_after":"2026-12-24T10:00:00Z","placement":{"path":"/incoming/draft"}}],"total":1,"has_more":false}}
```

### 8.46 会话能力查询：`session.capabilities`

- 通道：data/admin；最低档位：`read_only`；只读，忽略幂等键。
- 参数：`{}`。
- 结果 `SessionCapabilities`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `is_admin` | bool | 是否管理通道 |
| `principal` | `PrincipalRef` | 当前主体 |
| `effective_tier` | `CapabilityTier \| null` | 当前有效档位；管理通道为 `null` |
| `session` | `SessionInfo \| null` | data 通道当前会话信息；管理通道为 `null` |
| `library_id` | string | 当前库 UUID |
| `allowed_methods` | string[] | 当前上下文可用的普通方法名列表（管理员含 `admin.*` 全部方法），按字典序升序；不含任何令牌或秘密 |
| `job_scope` | `JobScopeInfo` | `{view, cancel}` |
| `candidate_sets` | `CandidateSetLimits` | `{max_sets, min_capacity, max_capacity, default_capacity, min_ttl_seconds, max_ttl_seconds, default_ttl_seconds}` |
| `supported_asset_classes` | string[] | 同 `server.info` |
| `supported_preview_kinds` | string[] | 同 `server.info` |
| `max_request_bytes` / `max_response_bytes` | u64 | 同 `server.info` |
| `max_content_read_bytes` | u64 | `content.read` 最大读取字节数 `16777216` |

- `job_scope`：`JobScopeInfo { view: "own_or_library_visible" | "all", cancel: "own" | "all" }`；data 会话为 `{view: "own_or_library_visible", cancel: "own"}`，管理通道为 `{view: "all", cancel: "all"}`（见 §3、§8.19、§8.50）。
- `candidate_sets`：`max_sets = 16`、`min_capacity = 1`、`max_capacity = 200`、`default_capacity = 200`、`min_ttl_seconds = 60`、`max_ttl_seconds = 604800`、`default_ttl_seconds = 86400`。
- `allowed_methods` 对 data 会话为所有 `admin_only = false` 且 `required_tier ≤ session.tier` 的方法（包含 `session.open`、`candidates.create/update/delete`、`assets.find_similar`、`jobs.cancel` 等 `read_only` 方法；`metadata_write` 及以上按档位包含 `assets.update_metadata`、`candidates.update_metadata` 等；不含任何 `admin.*`）。管理通道包含 §4 中全部方法（含 `admin.*`），按字典序排列。
- 失败：`unauthenticated`。相应类型见 `crates/shiori-api` 的 `SessionCapabilities`、`JobScopeInfo`、`CandidateSetLimits`。

```json
{"protocol_version":"1","id":"r60","ok":true,"result":{"is_admin":false,"principal":{"kind":"ai","id":"agent-claude"},"effective_tier":"read_only","session":{"session_id":"018f4c2a-0000-7000-8000-0000000000aa","principal":{"kind":"ai","id":"agent-claude"},"adapter":"mcp","tier":"read_only","scope":{"library_id":"018f4c2a-0000-7000-8000-0000000000ff"},"status":"active","created_at":"2026-12-23T10:00:00Z","expires_at":"9999-12-31T23:59:59Z","never_expires":true,"quota":{}},"library_id":"018f4c2a-0000-7000-8000-0000000000ff","allowed_methods":["analysis.coverage","approval.request","assets.export","assets.find_similar","assets.get","assets.search","candidates.create","candidates.delete","candidates.get","candidates.list","candidates.preview","candidates.update","collections.list","content.read","deliveries.get","deliveries.list","events.read","facets.list","jobs.cancel","jobs.get","jobs.list","previews.get","previews.read","server.info","session.capabilities","session.info","session.open"],"job_scope":{"view":"own_or_library_visible","cancel":"own"},"candidate_sets":{"max_sets":16,"min_capacity":1,"max_capacity":200,"default_capacity":200,"min_ttl_seconds":60,"max_ttl_seconds":604800,"default_ttl_seconds":86400},"supported_asset_classes":["static_image","frame_sequence","document","bundle","opaque"],"supported_preview_kinds":["frame","contact_sheet","filmstrip","slot_overlay"],"max_request_bytes":4194304,"max_response_bytes":67108864,"max_content_read_bytes":16777216}}
```

### 8.47 会话候选集：`candidates.create` / `get` / `update` / `delete` / `list`

候选集是会话（或管理通道）内的有序引用列表，不是新资产，不属于权威元数据。候选集仅所属会话或管理通道可访问；其他 data 会话对任何 ID 都返回 `not_found`（`details.reason = "candidate_set_not_found"`），不泄露存在性。过期集合（`expires_epoch <= now`）在访问/列表时惰性删除，随后 `get`/`update`/`delete`/`preview` 返回 `not_found`（`details.reason = "candidate_set_expired"`）。管理通道可创建 `owner_kind = "admin"` 的候选集并查看/管理全部候选集。

**共同约束**：

- `name`：可选，去除首尾空白后非空且 ≤ 120 字符（空串 `invalid_value`，超长 `too_long`）。
- `capacity`：1–200 整数，默认 `200`（越界 `invalid_request`，`field = "capacity"`，`reason = "out_of_range"`，附 `min`/`max`）。
- `ttl_seconds`：60–604800 整数，默认 `86400`（越界 `field = "ttl_seconds"`，`reason = "out_of_range"`）。
- 每个所有者（data 会话按会话、管理通道按 admin）最多 16 个活跃候选集；创建超限返回 `conflict`（`details.reason = "candidate_set_limit"`，`max_sets = 16`）。
- 候选项 `CandidateRefInput { asset_id, version_id?, sequence_name?, frame_key? }`：`asset_id` 非空；`version_id` 省略时捕获资产当前版本；指定版本必须存在且属于该资产；提供 `sequence_name` 时必须是该版本 Sequences 之一；提供 `frame_key` 时必须是 FrameMap 帧之一；同时提供时该帧必须在该序列播放列表内。引用验证失败（逐项）：资产不存在或已清除 → `not_found`（`reason = "asset_missing"`/`"asset_purged"`，附 `item_index`/`asset_id`）；资产在回收站 → `conflict`（`reason = "asset_not_active"`）；版本不存在/不属于资产 → `not_found`（`reason = "version_not_found"`）；未知序列/帧/帧不在序列 → `invalid_request`（`reason = "unknown_sequence"`/`"unknown_frame_key"`/`"frame_not_in_sequence"`，附 `item_index`）。同一候选集中完全相同的 `(asset_id, captured_version_id, sequence_name, frame_key)` 重复 → `invalid_request`（`reason = "duplicate_candidate_item"`）；项数超过容量 → `invalid_request`（`reason = "capacity_exceeded"`）。每项捕获 `metadata_revision`（捕获时资产修订）与稳定 `item_id`（小写 UUID）。
- 返回的 `CandidateSetView` 字段：`candidate_set_id`、`name?`、`owner_kind`（`"session"`/`"admin"`）、`owner_session_id?`、`owner_principal`（`PrincipalRef`）、`revision`、`capacity`、`count`、`valid_count`、`invalid_count`、`created_at`、`updated_at`、`expires_at`、`items[]`。每项 `CandidateItemView`：`index`（0 起始）、`item_id`、`asset_id`、`version_id`（捕获）、`sequence_name?`、`frame_key?`、`metadata_revision`（捕获）、`available`、`state`、`state_reason?`、`current_version_id?`、`current_metadata_revision?`、`hint?`、`asset?`。
- **解析状态**：每次读取重新解析当前目录：`valid`（资产活跃、当前版本等于捕获版本、序列/帧存在）；`version_changed`（当前版本不同于捕获版本，附 `current_version_id` 与换版提示 `hint`）；`trashed`（资产在回收站，`state_reason = "asset_trashed"`）；`missing`（资产已清除/不存在或捕获版本缺失，`state_reason` 为 `asset_missing`/`version_missing`）；`frame_missing`；`sequence_missing`；`unauthorized`（独立访问规则隐藏该资产；不返回摘要/版本/修订）。`available = true` 当且仅当 `state = "valid"`。`valid_count` 为 `valid` 项数，`invalid_count = count - valid_count`。`asset?` 仅在 `include_assets = true` 且资产存在/未清除且捕获版本可读时提供，`selected_version_id` 为捕获版本，元数据为资产当前权威值（可通过 `lifecycle`/换版状态判断可读性）。

#### `candidates.create`

- 通道 data/admin；最低档位 `read_only`；写命令，支持幂等键（同键同参重放返回原 `CandidateSetView`，不重复创建）。
- 参数 `CandidatesCreateParams { name?, capacity?, ttl_seconds?, items? }`（`items` 默认空列表；0–capacity 项）。
- 结果：新建候选集的 `CandidateSetView`（`asset` 省略）。
- 错误：`invalid_request`（参数/引用/重复/容量）、`not_found`、`conflict`（`asset_not_active`、`candidate_set_limit`）、`capability_required`、`unauthenticated`。

```json
{"protocol_version":"1","id":"r61","ok":true,"result":{"candidate_set_id":"018f4c2a-0000-7000-8000-0000000000dd","name":"round one","owner_kind":"session","owner_session_id":"018f4c2a-0000-7000-8000-0000000000aa","owner_principal":{"kind":"ai","id":"agent-claude"},"revision":1,"capacity":200,"count":1,"valid_count":1,"invalid_count":0,"created_at":"2026-12-23T10:00:00Z","updated_at":"2026-12-23T10:00:00Z","expires_at":"2026-12-24T10:00:00Z","items":[{"index":0,"item_id":"018f4c2a-0000-7000-8000-0000000000ee","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","metadata_revision":1,"available":true,"state":"valid","current_version_id":"018f4c2a-0000-7000-8000-000000000002","current_metadata_revision":1}]}}
```

#### `candidates.get`

- 通道 data/admin；最低档位 `read_only`；只读（可惰性清理过期集合）。
- 参数 `CandidatesGetParams { candidate_set_id, include_assets? }`（默认 `false`）。
- 结果 `CandidateSetView`；`include_assets = true` 时逐项附带捕获版本/当前可读状态的 `asset`。
- 错误：`not_found`（`candidate_set_not_found`/`candidate_set_expired`）、`invalid_request`、`unauthenticated`。

#### `candidates.update`

- 通道 data/admin；最低档位 `read_only`；写命令，支持幂等键。
- 参数 `CandidatesUpdateParams { candidate_set_id, expected_revision?, name?, capacity?, ttl_seconds?, mode?, items? }`：`mode` 为 `replace`（默认）或 `append`；`expected_revision` 提供时必须等于当前 `revision`，否则 `stale_revision`（`details.current = {candidate_set_id, revision, capacity, count}`，附 `current_revision`）。
- 行为：`replace` 校验输入项并按输入顺序重建全部项（新 `item_id`，索引从 0 起）；`append` 保留已有项并在末尾追加，与已有项重复或总项数超过容量返回 `invalid_request`（`duplicate_candidate_item`/`capacity_exceeded`）；`append` 时提供的新 `capacity` 小于已有项数返回 `invalid_request`（`field = "capacity"`，`reason = "capacity_below_count"`）。`ttl_seconds` 提供时从当前时间重设过期时间，省略保持原过期时间；`name` 提供时更新，省略保持；成功后 `revision + 1` 并更新 `updated_at`。
- 结果：更新后的 `CandidateSetView`（`asset` 省略）。
- 错误：`invalid_request`、`not_found`、`stale_revision`、`conflict`、`capability_required`、`unauthenticated`。

#### `candidates.delete`

- 通道 data/admin；最低档位 `read_only`；写命令，支持幂等键（同键重放返回原结果）。
- 参数 `CandidatesDeleteParams { candidate_set_id }`；结果 `CandidateDeleteResult { candidate_set_id, deleted: true }`；删除级联移除候选项。未知/其他会话/已过期集合返回 `not_found`（对应原因）。

#### `candidates.list`

- 通道 data/admin；最低档位 `read_only`；只读。
- 参数 `CandidatesListParams { include_assets? }`（默认 `false`）；先清理过期集合。data 会话只列出自己创建的集合，管理通道列出全部；按 `created_at` 降序、`candidate_set_id` 升序。
- 结果 `CandidateSetListResult { sets: CandidateSetSummary[] }`；`CandidateSetSummary` 为 `CandidateSetView` 去除 `items` 的字段。

### 8.48 候选集预览与写回：`candidates.preview` / `candidates.update_metadata`

#### `candidates.preview`

- 通道 data/admin；最低档位 `read_only`；只读（可写 Core 管理的预览派生缓存索引）。
- 参数 `CandidatesPreviewParams { candidate_set_id, index, kind, sequence?, frame_key?, frame_selector?, background?, columns? }`：`kind`/`sequence`/`frame_key`/`frame_selector`/`background`/`columns` 规则与 `previews.get`（§8.16）一致（`frame_selector` 仅 `kind = "frame"`，`representative` 回退与冲突规则相同）；`kind = "frame"` 时若显式给出 `frame_key` 或 `frame_selector`，不使用候选项捕获的 `frame_key`（显式 `frame_key` 与 `frame_selector` 同时给出报 `frame_selector_conflict`），否则默认使用候选项捕获的 `frame_key`（若存在）；`contact_sheet`/`filmstrip` 未提供 `sequence` 时默认使用候选项捕获的 `sequence_name`（若存在）。
- 行为：使用候选项捕获的 `version_id` 渲染并返回 `PreviewManifest`（与 `previews.get` 共用布局、缓存键、指纹与派生索引写入）；同时返回候选项归属、捕获版本、解析状态、`state_reason?`、`current_version_id?` 与 `hint?`。`CandidatesPreviewResult.frame_key` 仍为候选捕获值，`preview.frames[0].frame_key` 为实际选中帧。`state = "version_changed"`/`"trashed"` 时仍预览捕获版本；资产已清除/不存在、捕获版本不存在、帧/序列缺失返回 `not_found`（`reason = "asset_purged"`/`"asset_missing"`/`"version_missing"`/`"frame_missing"`/`"sequence_missing"`）；索引越界返回 `not_found`（`reason = "candidate_item_not_found"`，附 `index`）。
- 结果 `CandidatesPreviewResult`：`candidate_set_id`、`index`、`item_id`、`asset_id`、`version_id`（捕获）、`sequence_name?`、`frame_key?`、`state`、`state_reason?`、`current_version_id?`、`hint?`、`preview: PreviewManifest`。
- 错误：`invalid_request`、`not_found`、`unsupported_type`、`unauthenticated`。

#### `candidates.update_metadata`

- 通道 data（需 `metadata_write`）或 admin；写命令，支持幂等键（`dry_run = true` 不记录）。复用 `assets.update_metadata` 的全部补丁解析、字段策略、人工值保护、关系校验、仅补缺失、`dry_run`、`atomic` 与审批路径，不绕过任何策略。
- 参数 `CandidatesUpdateMetadataParams { candidate_set_id, dry_run?, atomic?, approval_id?, items: [{index, mode?, patch}] }`（1–100 项）：每项按候选项的捕获 `version_id` 作为 `expected_version`、捕获 `metadata_revision` 作为 `expected_metadata_revision`；`mode` 默认 `merge`，可为 `fill_missing`；`patch` 同 §8.11。
- 请求级顺序：先按 §6.1 在事务内校验幂等键并返回同键同参的存库结果/报告同键异参冲突（重放不消耗审批、不因候选集随后删除或过期而失败）；随后检查候选集可见性/归属与过期（不可见统一 `not_found`/`candidate_set_not_found`，过期惰性删除后 `candidate_set_expired`，不泄露存在性），最后校验参数与审批形状并逐项解析。
- 逐项前置（按此顺序）：候选集不可见/过期 → 请求级 `not_found`；`index` 不存在 → 逐项 `not_found`（`reason = "candidate_item_not_found"`）；补丁解析/自身关系错误 → 逐项 `invalid_request`；候选解析状态非 `valid` 时按状态失败：`version_changed` → 逐项 `stale_version`（`details.current = {asset_id, current_version_id}` 并附 `current_version_id`、`state = "version_changed"`、`hint`）；`trashed` → 逐项 `conflict`（`reason = "asset_not_active"`，`state = "trashed"`）；`missing` → 逐项 `not_found`（`reason = "candidate_asset_missing"`，`state = "missing"`）；`frame_missing`/`sequence_missing` → 逐项 `invalid_request`（对应 `reason`）；`unauthorized` → 逐项 `not_found`（`reason = "candidate_asset_missing"`，不返回摘要/版本/修订）。`valid` 时再按 §8.11 顺序检查资产活跃、修订（`stale_revision`）、版本（`stale_version`）、字段策略、人工值保护、关系目标与补丁应用。
- `approval_id`：请求必须恰为单项（多项 `invalid_request` / `single_item_required`）；审批动作绑定 `assets.update_metadata`，规范化参数为该项解析后的 `{items: [{asset_id, expected_metadata_revision（捕获值）, expected_version（捕获版本）, mode, patch}]}`；受限字段失败时自动创建/复用的审批也可由本方法携带 `approval_id` 重试或由等价 `assets.update_metadata` 重试；审批状态机、一次性消耗与预览摘要复核同 §8.41。
- 写回不修改候选集自身的 `revision` 或捕获的 `metadata_revision`；之后的再次写回会因捕获修订/版本过期而返回 `stale_revision`/`stale_version`，符合重新校验语义。成功条目的审计命令为 `candidates.update_metadata`（包含 `asset_id`、修订前后与变更字段，携带 `approval_id` 时记录），事件 `asset.metadata_updated`、outbox 与文本向量调度与 §8.11 相同。
- 结果 `CandidateUpdateMetadataResult`：`candidate_set_id`、`dry_run`、`atomic`、`items`（每项含 `index`、`asset_id`、`ok`、`error?`、`applied`、`status`、`changed_fields`、`skipped_fields?`、`metadata_revision?`、`metadata?`）、`success_count`、`failure_count`、`status`。`atomic = true` 且任一项失败时整批不写入，返回顶层 `conflict`（`details.reason = "atomic_batch_aborted"`，`failures[]` 含 `item_index`、`asset_id`、`error`）。
- 错误：`invalid_request`、`not_found`、`conflict`（含原子中止与审批）、`out_of_scope`、`stale_revision`、`stale_version`、`capability_required`、`unauthenticated`。

### 8.49 参考帧相似检索：`assets.find_similar`

- 通道 data/admin；最低档位 `read_only`；只读（可写预览派生缓存索引），忽略幂等键；不发起外部模型调用，不修改资产/索引代次/审计。
- 参数 `FindSimilarParams`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `reference` | `FindSimilarReference` | 必须且只能提供一种形式：`asset_id`（可带 `version_id?`、`sequence_name?`、`frame_key?`；时间媒体可带 `track_id?`、`time_ms?`）或 `candidate_set_id` + `index`（不得同时带资产/帧/轨道/时间字段）；否则 `invalid_request`（`field = "reference"`，`reason = "invalid_reference"`） |
| `granularity` | `"asset" \| "frame"`? | 默认 `asset`；其他值 `invalid_request` |
| `limit` | u32? | 默认 10，范围 1–50（越界 `invalid_request`，`field = "limit"`，`reason = "out_of_range"`） |
| `filters` | `SearchFilters`? | 与 `assets.search` 相同的硬过滤（含 `category` 精确匹配），在 Top-K 之前应用 |
| `preview` | `SearchPreviewRequest`? | 与检索相同的预览引用/内联预览请求（含可选 `max_size` 缩略上限） |
| `exclude_same_asset` | bool? | 默认 `true`：排除参考资产自身 |
| `include_identical_sources` | bool? | 默认 `false`：排除主文件 Blob 与参考主文件相同的其他资产（参考资产自身由 `exclude_same_asset` 控制） |
| `cursor` | string? | 不透明分页游标；绑定本库、参考、`filters`、`granularity`、`limit` 与同源选项；无效/不匹配返回 `invalid_request`（`field = "cursor"`，`reason = "invalid_cursor"`） |

- **参考解析**：
  - 资产形式：资产不存在或已清除 → `not_found`；回收站资产可显式引用其版本（按其当前/指定版本；捕获向量）；`version_id` 省略用当前版本，必须属于该资产；`sequence_name` 指定不存在的序列 → `not_found`（`reason = "sequence_not_found"`）；`frame_key` 指定不存在帧 → `not_found`，空帧 → `invalid_request`（`field = "reference.frame_key"`，`reason = "empty_frame"`）；省略 `frame_key` 时使用指定序列内非空帧（若提供序列）或该版本全部非空帧。参考帧列表只保留具有当前有效视觉向量的帧。
  - 时间媒体形式（阶段 5.2B）：参考资产类别为 `timed_media` 时，省略的 `track_id` 取第一条视频轨；`frame_key` 指定媒体帧键（不存在的帧 `not_found`，`reason = "frame_missing"`）；`time_ms` 按显示区间映射到媒体帧并记录 `start_ms`/`end_ms`（超出轨道时长 `invalid_request`，`field = "reference.time_ms"`，`reason = "out_of_range"`；轨道 `duration_ms` 未知时以最后帧显示区间结束作为有效时长）；非时间媒体提供 `track_id`/`time_ms` 返回 `invalid_request`（`field = "reference.track_id"`/`"reference.time_ms"`，`reason = "unsupported_asset_class"`），不静默忽略；两者均省略时使用当前采样的故事板/OCR 帧；`sequence_name` 不支持（`invalid_request`，`field = "reference.sequence_name"`，`reason = "invalid_reference"`）。参考帧列表仅保留具有当前有效视觉向量的媒体帧；无视频轨/无探测帧/无有效向量返回 `conflict`（`reason = "visual_index_missing"` 或 `not_found` 的 `track_not_found`/`frame_missing`）。`SimilarReferenceInfo` 增加可选 `track_id?`、`time_ms?`、`start_ms?`、`end_ms?`。
  - 候选集形式：候选集访问/过期/项不存在规则同 §8.47；候选项状态 `missing`/`frame_missing`/`sequence_missing` → `not_found`（对应原因）；`unauthorized` → `not_found`（不泄露存在性）；`valid`/`version_changed`/`trashed` 均使用捕获版本解析向量，并在结果 `reference` 中返回 `candidate_set_id`、`candidate_index`、`candidate_state`、`state_reason?` 与 `hint?`。
  - 视觉提供方/索引：当前无生效视觉提供方（未配置、禁用或提供方缺失）→ `conflict`（`reason = "visual_provider_unavailable"`，附 `hint`）；提供方存在但参考版本没有任何当前有效视觉向量（身份/摘要/维度匹配当前提供方）→ `conflict`（`reason = "visual_index_missing"`，附 `hint`、`asset_id`、`version_id`）。
- **检索与排序**：只考虑活跃资产的当前版本；先应用会话范围、生命周期与显式过滤。候选资产的视觉向量（含时间媒体采样帧向量）与参考帧向量逐对计算余弦相似度（需大于 `0.05`）；时间媒体目标帧返回 `timed_match`（`hit_basis = "similar"`，包含 `track_id`、`track_kind = "video"`、`start_ms`/`end_ms`、`frame_key`、`source_pts_ticks`、`time_base`、`similarity`）并在理由中给出时间定位；帧级对时间媒体媒体帧逐帧比较并返回帧级卡片；资产级在时间媒体上按候选资产取最佳帧。维度不匹配的对跳过并在 `retrieval.notes` 说明。资产级对每个候选资产取所有参考帧与候选帧对的最大相似度，记录达到该值的参考帧与候选帧，按相似度降序、`asset_id` 升序、候选帧键升序确定性 tiebreak；帧级对候选非空帧逐一取最大相似度，按相似度降序、`asset_id`、`frame_key` 升序 tiebreak。资产级在分页前合并近似副本（复用 §8.14 的 `near_duplicate` 条件，但主文件 Blob 相同的资产之间不合并，使 `include_identical_sources` 可观察），保留排名最高者并附加 `kind = "derived", field = "near_duplicates"` 合并原因。
- **结果** `FindSimilarResult`：`reference: SimilarReferenceInfo`（`asset_id`、`version_id`、`frames[]`、`frame_key?`、`sequence?`、`candidate_set_id?`、`candidate_index?`、`candidate_state?`、`state_reason?`、`hint?`）、`items: SearchCard[]`、`index_generation`、`retrieval: RetrievalInfo`（`modes_used` 包含 `visual_vector`，帧级含 `frame_index`；`coverage` 同搜索，含 `visual_vector_indexed`；`notes` 诚实说明只使用视觉向量、同源排除数量、维度不匹配与派生暂停等）、`has_more`、`next_cursor?`、`truncated`、`truncation_reasons`、`inline_preview_returned?`、`inline_preview_omitted?`、`suggestions`。`inline_preview_returned`/`inline_preview_omitted` 与 `assets.search` 相同，仅在 `preview.inline = true` 且存在预览处理时返回；`omitted > 0` 时 `truncated = true`。每张卡片的 `reasons` 至少包含一条 `kind = "similar"`、`field = "visual_similarity"` 的理由（`detail` 含参考资产、版本、帧与相似度），并带可选 `similar_reference: {reference_asset_id, reference_version_id, reference_frame_key?, reference_sequence?, similarity}`；其余字段、编号预览/内联预览与处理状态复用 `assets.search` 的卡片构造规则。
- 分页游标载荷绑定本库、参考形式参数、`filters`、`granularity`、`limit`、`exclude_same_asset`、`include_identical_sources` 与偏移并带校验和；篡改、参数不匹配或偏移越界返回 `invalid_cursor`。
- 错误：`invalid_request`、`not_found`、`out_of_scope`、`conflict`（`visual_provider_unavailable`/`visual_index_missing`/`search_snapshot_changed`）、`unauthenticated`。

```json
{"protocol_version":"1","id":"r62","ok":true,"result":{"reference":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","frames":["f00"],"frame_key":"f00","sequence":"default"},"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000003","version_id":"018f4c2a-0000-7000-8000-000000000004","asset_class":"frame_sequence","title":"相近素材","tags":[],"facts":{"source_width":64,"source_height":64,"frame_structure_mode":"single","slot_count":1,"empty_slot_count":0,"has_alpha_channel":true,"transparent_pixel_count":0,"is_fully_opaque":true},"matched_sequence":"default","matched_frame_key":"f00","reasons":[{"kind":"similar","field":"visual_similarity","detail":"similar to reference asset 018f4c2a-0000-7000-8000-000000000001 version 018f4c2a-0000-7000-8000-000000000002 frame f00 (similarity 0.9900)"}],"processing":{"previews":"ready","search_index":"ready","derived_paused":false},"similar_reference":{"reference_asset_id":"018f4c2a-0000-7000-8000-000000000001","reference_version_id":"018f4c2a-0000-7000-8000-000000000002","reference_frame_key":"f00","reference_sequence":"default","similarity":0.99}}],"index_generation":4,"retrieval":{"modes_used":["visual_vector"],"coverage":{"total_active":2,"lexical_indexed":2,"semantic_indexed":0,"derived_features_indexed":2,"text_vector_indexed":0,"visual_vector_indexed":2},"notes":["visual similarity search uses current visual embeddings only"]},"has_more":false,"truncated":false,"truncation_reasons":[],"suggestions":[]}}
```

### 8.50 任务取消与历史：`jobs.cancel` / `job_history`

- 通道 data/admin；最低档位 `read_only`；忽略幂等键；写任务状态与只追加历史（不修改权威资产/内容/交付输出）。参数 `CancelJobParams { job_id, reason? }`（`reason` ≤ 512 字符，超长 `invalid_request`，`field = "reason"`）。
- **可见性与所有权**：admin 通道可取消全部任务；data 会话仅可取消自己创建的任务（`owner.kind = "session"` 且 `session_id` 为自身）。对 data 会话可见（自己创建或 `library_visible = true`）但非其所有的任务返回 `out_of_scope`（`details.reason = "job_not_owned"`）；不可见或不存在统一 `not_found`（`details = {}`）。
- **结果与状态分支** `JobCancelResult { job_id, kind, previous_status, status, cancel_outcome, cancelled, reason?, published_outputs: PublishedJobOutput[], message }`，`cancel_outcome` 取值 `cancelled`/`cancel_requested`/`already_cancelled`/`already_terminal`：

| 原状态 | 行为 | 结果 |
|---|---|---|
| `queued` | 事务内立即置 `cancelled`、写 `finished_at`/`cancel_reason`，不再派发工作单元或产生输出；`analysis_batch` 关联的 queued `analysis_units` 标记为 `skipped`（错误原因 `job_cancelled`） | `previous_status = queued`，`status = cancelled`，`cancel_outcome = cancelled`，`cancelled = true`，`published_outputs = []` |
| `running` | 首次取消写入 `cancel_requested_at`/`cancel_reason` 与 `cancel_requested` 历史并取消尚未派发的 queued 分析单元；运行器与 worker 在项目/帧循环边界协作停止，停止生成新输出、清理暂存，已生效/已发布输出保留，最终状态 `cancelled`。重复取消返回相同 `cancel_requested` 且不重复追加历史 | `previous_status = running`，`status = running`，`cancel_outcome = cancel_requested`，`cancelled = false`，`reason` 回显请求原因或既有原因 |
| `cancelled` | 幂等返回当前状态与已持久化输出摘要 | `cancel_outcome = already_cancelled`，`cancelled = true`，`status = cancelled` |
| `succeeded`/`partial`/`failed` | 不改变任务状态、结果或已发布输出，仅在结果摘要中返回已发布输出 | `cancel_outcome = already_terminal`，`cancelled = false`，`previous_status = status`，`published_outputs` 为摘要 |

- `PublishedJobOutput { kind, id, status, summary }`：`export_assets` 成功交付给出 `kind = "delivery"`、`id = delivery_id`、`status = "delivered"` 与目标路径/输出数/清单摘要（`aborted` 的失败交付不列出）；`save_as` 成功给出 `kind = "asset"`（新资产 ID、版本/来源摘要）；`import_commit` 列出成功项对应的 `kind = "asset"`（`id = asset_id`，摘要含 source/index）；`analysis_batch` 给出 `kind = "analysis_results"`、`id = job_id` 与成功/失败/总数摘要；`media_index` 给出 `kind = "media_index"`、`id = asset_id`、`status = result.status` 与 version/stage 摘要（资产不可读时不列出）。
- `JobCancelResult` 其他字段：`kind` 为任务类型；`cancelled` 表示任务是否已处于 `cancelled`；`message` 为可读说明；`reason?` 在本次生效或既有取消原因存在时给出。
- **分析任务协作取消**：取消请求阻止保存点后新派发该任务的 queued `analysis_units`（置 `skipped`，`error_json` 原因 `job_cancelled`），在途 `running` 调用允许完成并正常结算费用、用量与出域日志；待处理项在取消后按 `failed`/`job_cancelled` 结果收尾。若取消请求发生时仍有未启动/待处理工作，任务最终以 `cancelled` 收尾并写入 `AnalysisBatchJobResult` 结果摘要；若全部工作已完成则按既有终态收尾，不覆盖已发布结果。
- **任务历史** `job_history`：只追加表 `job_history(seq, job_id, at, kind, detail_json)`，`jobs.get` 的 `JobView.history` 按 `seq` 升序返回 `JobHistoryEntry { seq, at, kind, detail }`。记录事件：创建入队 `queued`（detail 含 total）；worker/调度器开始执行 `started`（含 attempt）；失败重试 `retry`（含 attempt、error_code、reason；重启中断恢复把 running 重置为 queued 时同样记录 `retry`，reason = `interrupted`）；终态 `succeeded`/`partial`/`failed`（含 status、completed、total 与可选 error_code/reason）；取消请求 `cancel_requested`（含 reason、pending_items）；取消完成 `cancelled`（含 reason）；库恢复把未完成任务标为失败时记录 `failed`（reason = `library_restored`）。对已取消任务的重复取消不追加历史；终态任务取消不追加历史。`jobs.list` 的 `JobSummary` 字段保持不变（不含 `history`/`result`/`error`）。
- 错误：`invalid_request`、`not_found`、`out_of_scope`（`job_not_owned`）、`unauthenticated`。

```json
{"protocol_version":"1","id":"r63","ok":true,"result":{"job_id":"018f4c2a-0000-7000-8000-0000000000bb","kind":"export_assets","previous_status":"queued","status":"cancelled","cancel_outcome":"cancelled","cancelled":true,"reason":"no longer needed","published_outputs":[],"message":"job cancelled"}}
```

### 8.51 模型能力矩阵：`admin.analysis.capabilities`

- 通道：仅 admin；最低档位管理员；只读，忽略幂等键。
- 参数 `{}`（`AnalysisCapabilitiesParams`）。
- 结果 `AnalysisCapabilitiesResult`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `providers` | `AnalysisProviderCapabilityView[]` | 按 `provider_id` 升序；每项 `{provider_id, kind, endpoint, model, model_version, enabled, deployment, local_capabilities, shared_image_text_space, capabilities, tasks}` |
| `providers[].tasks` | `AnalysisProviderTaskCapability[]` | 该提供方声明的可配置任务（五类策略任务 `semantic_analysis`/`text_embedding`/`visual_embedding`/`ocr`/`transcription` 及可选 `multimodal_rerank`）；每项 `{task_kind, locality:"local"\|"external", requires_outbound:bool, space_id?:string, dimensions:u32[], dimension_consistent:bool}` |
| `active_heads` | `IndexHeadView[]` | 已有索引头任务的活跃/上一代视图（§8.53；仅 `text_embedding`/`visual_embedding` 可产生索引头） |
| `tasks` | `AnalysisActiveTaskView[]` | 固定顺序 `semantic_analysis`、`text_embedding`、`visual_embedding`、`ocr`、`transcription`；每项 `{task_kind, head?:IndexHeadView, active_provider_id?, active_model?, active_model_version?, active_space_id?, active_head_generation?, provider_state, local, requires_outbound}` |
| `summary` | `AnalysisCapabilitiesSummary` | `{total_active, semantic_indexed, text_vector_indexed, visual_vector_indexed, task_coverage:[{task_kind, covered_assets, partial_assets, waiting_assets, failed_assets, pending_assets, total_active}]}` |

- `providers[].tasks` 仅列出提供方声明能力中的任务；`space_id` 按 §7.6 确定性派生，`dimensions` 为该提供方身份/任务下已存向量的不同维度升序列表（无向量为 `[]`，`dimension_consistent` 当且仅当维度数 ≤ 1；语义/OCR 无向量时为 `[]`/`true`；`multimodal_rerank` 无独立空间，`space_id` 省略、维度为空、局部性跟随 `visual_embedding`；`transcription` 只产生结果/内容单元而不写入向量空间，省略 `space_id`、`dimensions = []`、`dimension_consistent = true`）。`requires_outbound = !local`。
- `active_provider_id`/`active_model`/`active_model_version` 为当前生效（活跃索引头，否则策略解析）且就绪的提供方身份，缺失时省略；`active_space_id` 与 `active_head_generation` 在存在活跃索引头时保留索引头空间/代次（即使提供方当前不可用），否则仅当生效提供方就绪时给出派生 `space_id`；`transcription` 无向量空间，`active_space_id` 省略。`provider_state` 取 `ready`/`missing`/`disabled`/`identity_mismatch`。
- `summary` 复用 `analysis.coverage` 的覆盖口径：`total_active` 为全库活跃资产数，`semantic_indexed` 为存在当前有效语义建议（含部分覆盖）的活跃资产数，`text_vector_indexed`/`visual_vector_indexed` 与检索 `retrieval.coverage` 口径一致，`task_coverage` 对应覆盖率任务统计。
- 失败：`unauthenticated`、`capability_required`（data 通道）。

### 8.52 切换预演与提交：`admin.analysis.switch.preview` / `submit`

- 通道：仅 admin；`preview` 只读（忽略幂等键，不写库、不发起 provider 调用）；`submit` 为写命令，支持幂等键与审计。
- 参数 `AnalysisSwitchParams { targets:[{task_kind, provider_id}], asset_ids?:[uuid], asset_class?:"static_image"|"frame_sequence", collection_id?:uuid, retry_failed?:bool }`：`targets` 长度 1–4；`task_kind` 必须是 `text_embedding` 或 `visual_embedding` 且不重复（其他可配置任务返回 `invalid_request`，`field = "task_kind"`，`reason = "unsupported_task"`；未知/非法任务 `reason = "invalid_value"`）；`asset_ids`、`asset_class` 与 `collection_id` 互斥（同时提供两个及以上返回 `invalid_request`，`field = "asset_class"`，`reason = "conflict"`）；三者均省略表示全库活跃资产；`asset_ids` 不存在/非活跃/非法 ID 列在 `excluded`；目标 `provider_id` 必须存在，否则 `not_found`（`details.reason = "provider_missing"`、`details.provider_id`）。提供方禁用或缺少目标任务能力时仍可预演/提交，但单元计入 `restricted_units` 并以 `wait_reason = "provider_disabled"` 留在队列。
- 每个目标使用目标提供方当前配置的模型/版本身份（不读取或修改活跃索引头）生成固定（pinned）工作单元：`provider_pinned = 1`，`provider_id`/`model`/`model_version` 写入目标身份，`visual_embedding`/`ocr` 输入摘要按目标身份计算；文本摘要不含提供方身份但结果/向量键保留身份。单元选择、可复用、受限、预计费用、`wait_reason` 与 `excluded` 语义同普通批次预演（§8.22），只是按目标身份判定可复用与固定目标；计算外部/本地调用数时按目标提供方对应任务的局部性划分（本地目标 `external_calls = 0`、`local_calls = pending_units`，外部目标相反；受限单元不计预计调用）。
- `preview` 结果 `AnalysisSwitchPreviewResult { targets: AnalysisSwitchTargetPreview[], summary: AnalysisSwitchSummary }`：
  - `AnalysisSwitchTargetPreview`：`{task_kind, provider_id, model, model_version, space_id, current_generation?, eligible_assets, pending_units, reusable_units, restricted_units, estimated_calls, estimated_cost_cents, external_calls, local_calls, wait_reason?, excluded}`。`current_generation` 为该任务当前活跃索引头代次（无索引头省略）；`estimated_calls = pending_units`；`estimated_cost_cents = pending_units * cost_cents_per_call`（受限或无可用提供方时为 0）。
  - `AnalysisSwitchSummary`：`{targets, eligible_assets, pending_units, reusable_units, restricted_units, estimated_calls, estimated_cost_cents, external_calls, local_calls}`，为各目标对应字段之和（资产按目标分别计数，可能重叠）。
- `submit` 不切换查询使用的索引头。为每个目标：
  - 若存在活跃（`queued`/`running`）且载荷 `switch = true`、目标身份/空间/`retry_failed`/资产范围覆盖本次请求并覆盖本次全部候选固定单元的切换批次任务，复用该任务及其 `AnalysisBatchSubmitResult`（不重复入队、不新建任务）。普通批次与切换批次、不同目标或不同身份的批次不互相复用。
  - 否则创建一个 `kind = "analysis_batch"` 任务（owner admin、`library_visible = true`），每个候选固定单元一个 job item；`unit_count = pending_units + restricted_units`，`reused_count = reusable_units`，`estimated_cost_cents` 同预演；`retry_failed = true` 时仅重排同目标身份下现有 `failed`/`unknown` 以及 `skipped` 且 `error.reason = "job_cancelled"` 或 `"provider_changed"` 的单元，其余已有有效结果计为可复用。任务载荷记录 `switch = true`、`switch_targets`（目标任务/提供方/模型/版本/空间）与 `space_ids`；受限单元以 `queued` + `wait_reason` 留在队列；任务/条目终态与等待语义同 §8.22。每个新任务写审计（命令 `admin.analysis.switch.submit`，资源 `analysis_switch:<job_ids>`，detail 含各目标 job/单元/复用/预计费用）与标准任务历史/事件。
  - 结果 `AnalysisSwitchSubmitResult { targets: AnalysisSwitchTargetSubmit[] }`，每项 `{task_kind, provider_id, model, model_version, space_id, submit: AnalysisBatchSubmitResult}`。幂等键保存整个响应；同键同参重放返回同一组 `job_id`，同键异参返回 `conflict`（`idempotency_key_reused_with_different_params`）。
- 错误：`invalid_request`、`not_found`（`provider_missing`）、`conflict`（幂等键复用）、`capability_required`、`unauthenticated`。

```json
{"protocol_version":"1","id":"r64","ok":true,"result":{"targets":[{"task_kind":"text_embedding","provider_id":"stub-b","model":"model-b","model_version":"2","space_id":"9f2c6a4d7b1e8c30a5d4f6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091","current_generation":1,"eligible_assets":2,"pending_units":1,"reusable_units":1,"restricted_units":0,"estimated_calls":1,"estimated_cost_cents":2,"external_calls":1,"local_calls":0,"excluded":[]}],"summary":{"targets":1,"eligible_assets":2,"pending_units":1,"reusable_units":1,"restricted_units":0,"estimated_calls":1,"estimated_cost_cents":2,"external_calls":1,"local_calls":0}}}
```

```json
{"protocol_version":"1","id":"r65","ok":true,"result":{"targets":[{"task_kind":"text_embedding","provider_id":"stub-b","model":"model-b","model_version":"2","space_id":"9f2c6a4d7b1e8c30a5d4f6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091","submit":{"job_id":"018f4c2a-0000-7000-8000-0000000000cc","task_kind":"text_embedding","status":"queued","unit_count":1,"reused_count":1,"estimated_cost_cents":2}}]}}
```

### 8.53 索引头激活与回滚：`admin.analysis.switch.activate` / `rollback`

- 通道：仅 admin；写命令，支持幂等键、审计与事件 `analysis.index_head_changed`。
- `admin.analysis.switch.activate` 参数 `AnalysisSwitchActivateParams { task_kind, provider_id, expected_generation?:u32, allow_partial?:bool }`（`allow_partial` 默认 `false`）：
- 校验任务为 `text_embedding` 或 `visual_embedding`（其他可配置任务返回 `invalid_request`，`reason = "unsupported_task"`；未知/非法任务 `reason = "invalid_value"`）；`provider_id` 必须存在（`not_found`，`reason = "provider_missing"`）、启用（`conflict`，`reason = "provider_disabled"`）且声明该任务能力（`conflict`，`reason = "provider_capability_missing"`）。
  - 若 `expected_generation` 提供且不等于当前活跃索引头代次（无索引头视为 `null`）返回 `conflict`（`reason = "stale_generation"`，`details.current_generation`，无头时为 `null`）。
  - 若当前活跃索引头已经是同一提供方/模型/版本/空间，返回当前 `IndexHeadView`（不递增代次、不追加事件/审计；仍记录幂等键）。
  - `allow_partial = false` 时：若存在针对该目标身份且未终态（`queued`/`running`）的切换构建任务，或该目标空间的覆盖率不完整（`covered_assets < applicable_assets`），返回 `conflict`（`reason = "switch_build_incomplete"`，`details.coverage` 为 `{total_active, applicable_assets, covered_assets, partial_assets, pending_assets}`，存在活跃构建任务时附 `details.job_id`）。`allow_partial = true` 允许提前激活。
  - 原子写入索引头：新目标为活跃，旧活跃（若有）保存为 `previous`；新 `generation = 旧 generation + 1`（无旧头为 1）；`switch_job_id` 为匹配该目标身份的最新切换构建任务（活跃或最近），无则省略；`activated_at` 为当前时间。递增 `index_generation`，插入 `analysis.index_head_changed` 事件（`action = "activate"`，含任务、提供方、模型、版本、代次、前后空间、切换任务与 `allow_partial`）并写审计（命令 `admin.analysis.switch.activate`，资源 `analysis:index_head:<task_kind>`，detail 同上）。
  - 同一任务中状态为 `queued` 且 `provider_pinned = 1`、目标身份与新活跃索引头不一致的固定单元被置为 `skipped`（`error.reason = "index_head_changed"`，关联 job item 标为失败），不再为新旧任何目标付费；`running` 与已终态单元及其已有结果保留。分析调度标记为需刷新。返回 `IndexHeadView`。
- `admin.analysis.switch.rollback` 参数 `AnalysisSwitchRollbackParams { task_kind, expected_generation?:u32 }`：
  - 无活跃索引头返回 `conflict`（`reason = "no_index_head"`）；`expected_generation` 不匹配返回 `conflict`（`reason = "stale_generation"`，`details.current_generation`）。
  - 存在上一代时交换活跃与上一代：新的活跃为原上一代，新的 `previous` 为原活跃，`generation = 原 generation + 1`，`activated_at` 为当前时间，`switch_job_id` 省略；可再次回滚/激活。无上一代时删除索引头并回退到 v1 策略解析（`fallback_to_policy = true`）。
  - 递增 `index_generation`，写 `analysis.index_head_changed`（`action = "rollback"`）事件与审计（命令 `admin.analysis.switch.rollback`，资源 `analysis:index_head:<task_kind>`）；跳过目标身份与恢复后活跃身份不一致的排队固定单元（回退策略时以策略解析身份为准，无可用提供方则跳过全部该任务排队固定单元），旧空间全部向量/结果/用量保留。结果 `AnalysisSwitchRollbackResult { task_kind, head?:IndexHeadView, fallback_to_policy: bool }`（删头回退策略时 `head` 省略）。
- `IndexHeadView { task_kind, active: IndexHeadTarget, previous?: IndexHeadTarget }`；`IndexHeadTarget { provider_id, model, model_version, generation, space_id, switch_job_id?, activated_at }`。
- 错误：`invalid_request`、`not_found`、`conflict`（`provider_disabled`/`provider_capability_missing`/`stale_generation`/`switch_build_incomplete`/`no_index_head`/幂等键复用）、`capability_required`、`unauthenticated`。

```json
{"protocol_version":"1","id":"r66","ok":true,"result":{"task_kind":"text_embedding","active":{"provider_id":"stub-b","model":"model-b","model_version":"2","generation":1,"space_id":"9f2c6a4d7b1e8c30a5d4f6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091","switch_job_id":"018f4c2a-0000-7000-8000-0000000000cc","activated_at":"2026-12-23T10:00:00Z"}}}
```

### 8.54 索引状态：`admin.analysis.index.status`

- 通道：仅 admin；只读，忽略幂等键。
- 参数 `AnalysisIndexStatusParams { task_kind?: TaskKind }`；非法/未知任务为 `invalid_request`。提供 `task_kind` 时只返回该任务的 `heads` 项与包含该任务的空间。
- 结果 `AnalysisIndexStatusResult { heads: IndexHeadStatusView[], spaces: IndexSpaceView[], usage_today: IndexUsageToday }`：
  - `IndexHeadStatusView`：`{task_kind, head?:IndexHeadView, build_job?:IndexBuildJobView, coverage?:IndexSpaceCoverage, previous_coverage?:IndexSpaceCoverage}`。按固定任务顺序输出五类可配置任务（或过滤后的任务；`transcription` 无索引头与空间覆盖）；`head` 为该任务活跃索引头（无则省略，仅 `text_embedding`/`visual_embedding` 可有）；`build_job` 为匹配活跃索引头目标身份的最新切换构建任务 `{job_id, status, progress:{completed,total}, provider_id, model, model_version, space_id}`（无则省略）；`coverage` 为活跃索引头空间的覆盖率，`previous_coverage` 为上一代索引头空间的覆盖率（均 `{total_active, applicable_assets, covered_assets, partial_assets, pending_assets}`；无对应索引头时省略）。
  - `IndexSpaceView`：`{space_id, provider_id, model, model_version, tasks:[TaskKind], shared_image_text_space, dimensions:u32[], dimension_consistent, active, previous, coverage:IndexSpaceTaskCoverage[], usage:IndexSpaceUsage}`。空间集合来自活跃/上一代索引头、已存 `analysis_vectors`/`analysis_results`（排除不产生向量空间的 `transcription`）的不同提供方身份以及固定工作单元（`provider_pinned = 1`）的目标身份，按 `(space_id, provider_id, model, model_version)` 去重；共享图文空间在 `tasks` 中同时列出 `text_embedding` 与 `visual_embedding`；`coverage` 每项 `{task_kind, total_active, applicable_assets, covered_assets, partial_assets, pending_assets}`；`active` 表示当前生效配置（活跃索引头或策略解析）使用该空间，`previous` 表示它是某任务当前上一代索引头空间；`dimensions` 为已存向量维度升序去重，`dimension_consistent = dimensions.len() <= 1`。
  - `IndexSpaceUsage`：`{total_calls, succeeded_calls, failed_calls, unknown_calls, reserved_calls, cost_cents, external_calls, local_calls, external_cost_cents, local_cost_cents}`，为该空间身份（按提供方/模型/版本与其任务集合映射的 `task_kind`，`text_embedding` 含 `query_embedding`，`visual_embedding` 含 `query_embedding` 与 `multimodal_rerank`，共享空间取任务并集并去重）跨全部预算日的累计台账；`total_calls = succeeded_calls + failed_calls + unknown_calls`，`cost_cents` 为完成调用的费用合计，`external_calls`/`local_calls` 与对应费用按行 `external` 标志划分。
  - `IndexUsageToday { day, external_calls, external_spent_cents, local_calls, local_spent_cents }`：当前库本地预算日按完成调用（`succeeded`/`failed`/`unknown`）统计的外部/本地调用与费用合计。
- 失败：`invalid_request`、`capability_required`、`unauthenticated`。

### 8.55 冻结样本空间比较：`admin.analysis.index.compare`

- 通道：仅 admin；读操作但会记录审计、可能发起计费查询调用并写用量/出域日志；忽略幂等键；**不修改活跃索引头**或策略配置。
- 参数 `AnalysisCompareParams { task_kind, from: AnalysisCompareSelector, to: AnalysisCompareSelector, samples: AnalysisCompareSample[], limit?:u32 }`：
  - `task_kind` 仅支持 `text_embedding` 或 `visual_embedding`，其他值 `invalid_request`（`field = "task_kind"`，`reason = "invalid_value"`）。
  - `AnalysisCompareSelector { provider_id?:string, generation?:u32, head?: "active"|"previous" }` 必须且只能提供一种形式（否则 `invalid_request`，`field = "from"|"to"`，`reason = "invalid_selector"`）。`provider_id` 必须存在且声明该任务能力（缺失 `not_found`/`provider_missing`，缺能力 `conflict`/`provider_capability_missing`），身份使用该提供方当前模型/版本；`head = "active"` 需要活跃索引头（否则 `conflict`/`no_index_head`），`head = "previous"` 需要上一代（否则 `conflict`/`no_previous_head` 或无头时 `no_index_head`）；`generation` 必须为正且匹配当前活跃或上一代代次（否则 `not_found`/`generation_not_found`）。
  - `samples` 1–100 项；每项 `AnalysisCompareSample { id?, query:string, filters?:SearchFilters, expected_asset_ids?:[uuid], must_exclude_asset_ids?:[uuid], no_result?:bool }`：`id` 若提供为 1–128 字符；`query` 与 `filters` 不能同时为空；资产 ID 必须为合法 UUID；`no_result = true` 且 `expected_asset_ids` 非空返回 `invalid_request`。`limit` 默认 10，范围 1–50。
- 行为：每个样本对每个空间执行与 `assets.search` 相同的资产级检索管线（同样的硬过滤、词法、向量与可选多模态重排、融合与排序），仅将所选任务的空间覆盖为比较目标的提供方身份/空间/代次；另一模态与其他路径保持当前生效配置。查询向量/重排使用被比较提供方身份，但仍受策略 `enabled`、外发授权（本地免授权）、预算、并发、用量、出域日志审计约束；失败或不可用按检索降级规则说明。比较不请求预览，不切换活跃索引头，不写入租约/索引头；样本规范化 JSON 的 SHA-256 写入审计。
- 指标：
  - `AnalysisCompareQueryResult { id?, query, result_asset_ids:[uuid], recall_at_k?, mrr, ndcg_at_k?, no_result, no_result_correct?, hard_constraint_violations, provider_calls, cost_cents, notes }`。`result_asset_ids` 按检索排序取前 `limit`；`expected_asset_ids` 非空时 `recall_at_k = |expected ∩ topK| / |expected|`、`mrr` 为首个命中期望资产的倒数排名（无命中 0）、`ndcg_at_k` 以二值相关性计算 DCG/IDCG；`no_result` 且未声明期望资产时 `no_result_correct = result_asset_ids.is_empty()`。`hard_constraint_violations` 为同时不满足有效硬过滤或命中 `must_exclude_asset_ids` 的返回卡片数（每卡至多计一次）。
  - `AnalysisCompareMetrics { queries, recall_at_k?, mrr, ndcg_at_k?, no_result_accuracy, hard_constraint_violations, provider_calls, cost_cents, per_query }`：`recall_at_k`/`ndcg_at_k` 为有期望资产样本的均值（无此类样本时省略）；`mrr` 为有期望资产样本的均值（无此类样本为 0）；`no_result_accuracy` 为 `no_result` 样本中无结果正确的比例（无此类样本为 1.0）；其余为求和。`provider_calls`/`cost_cents` 为该空间比较期间触发的查询向量/重排调用与计费费用。
  - `AnalysisCompareDelta { recall_at_k?, mrr, ndcg_at_k?, no_result_accuracy, hard_constraint_violations, provider_calls, cost_cents }` 为 `to - from`（`recall_at_k`/`ndcg_at_k` 仅两侧均有时给出）。
  - 结果 `AnalysisIndexCompareResult { task_kind, from: AnalysisCompareSpaceInfo, to: AnalysisCompareSpaceInfo, sample_hash, k, from_metrics, to_metrics, delta, notes }`；`AnalysisCompareSpaceInfo { provider_id, model, model_version, space_id, generation? }`。写审计 `admin.analysis.index.compare`（资源 `analysis:index_compare`，detail 含 `task_kind`、`sample_hash`、`sample_count`、`k`、`from`/`to` 空间信息与两侧指标摘要）；比较触发的查询调用另按 §8.20 记录用量/出域/审计。
- 错误：`invalid_request`、`not_found`、`conflict`、`capability_required`、`unauthenticated`。

```json
{"protocol_version":"1","id":"r67","ok":true,"result":{"task_kind":"text_embedding","from":{"provider_id":"empty","model":"model-empty","model_version":"1","space_id":"0e1f2a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f7"},"to":{"provider_id":"good","model":"model-good","model_version":"1","space_id":"1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f80"},"sample_hash":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","k":5,"from_metrics":{"queries":3,"recall_at_k":0.0,"mrr":0.0,"ndcg_at_k":0.0,"no_result_accuracy":1.0,"hard_constraint_violations":0,"provider_calls":0,"cost_cents":0,"per_query":[]},"to_metrics":{"queries":3,"recall_at_k":1.0,"mrr":1.0,"ndcg_at_k":1.0,"no_result_accuracy":0.0,"hard_constraint_violations":1,"provider_calls":3,"cost_cents":9,"per_query":[]},"delta":{"recall_at_k":1.0,"mrr":1.0,"ndcg_at_k":1.0,"no_result_accuracy":-1.0,"hard_constraint_violations":1,"provider_calls":3,"cost_cents":9},"notes":["frozen-sample compare overrides the text_embedding space only; the active index head is unchanged"]}}
```


### 8.56 权利事实：`assets.rights.get`、`admin.rights.get` / `revise` / `backfill` / `revert`

权利事实是 Asset 的权威属性，与描述性元数据分离，不能经 `assets.update_metadata`/`assets.revert_metadata`/`assets.review_metadata`、MCP 元数据写工具或内容写命令修改。数据会话只读，受 §8.57 字段读取访问控制；管理方法仅 admin 通道。

**字段与状态**：

| 字段 | 值 | 校验 |
|---|---|---|
| `source_credential` | 字符串（trim 后非空，≤512 字符） | 已知时必填 |
| `license_scope` | 字符串（≤512） | 已知时必填 |
| `valid_from` | RFC 3339 带时区时间戳，规范化为 UTC `YYYY-MM-DDTHH:MM:SSZ` | 仅接受完整 RFC 3339；date-only/非法格式返回 `invalid_request`（`reason = "invalid_time_format"`）；并存 epoch 秒 |
| `valid_until` | 同上 | 同上；派生 `status` |
| `responsible_party` | 字符串（≤512） | 已知时必填 |
| `review_status` | `unknown` / `unreviewed` / `accepted` / `rejected` | 默认 `unknown`；人工判断，`backfill` 不覆盖已知值 |
| `note` | 字符串（≤4096） | 已知时非空 |

每个字段保存 `{known: bool, value?: string}`；`known=false` 时省略或 `null` value（`fields` 响应省略 `value`）。`known=true` 必须提供非空合法 value；`known=false` 携带非空 value 返回 `invalid_request`（`reason = "value_not_allowed"`）；未知字段名返回 `invalid_request`（`unknown_field`）。派生 `status`：`valid_until` 已知且 `now_epoch >= valid_until_epoch` 为 `expired`，否则 `valid`；`valid_until` 未知为 `unknown`。时间使用 Core 测试时钟 `now_epoch`，不依赖分析时区。查询过滤只使用已知事实；具体用途是否合法由人工判断，不提供自动合规裁决。

`RightsView`：

```ts
{
  asset_id: string;
  revision: u64;
  status: "valid" | "expired" | "unknown";
  fields: Record<RightsField, { known: boolean; value?: string }>;
  field_sources?: Record<RightsField, RightsSource>; // 仅列出的可读字段
  history?: RightsHistoryEntry[]; // 仅 include_history=true 时
}
RightsSource = {
  kind: "import" | "ai" | "human" | "admin" | "system";
  principal_kind?: "ai" | "human";
  principal_id?: string;
  session_id?: string;
  adapter?: string;
  written_at: string;
  reason?: string;
  policy?: string; // rights_revise | rights_backfill | rights_revert | schema_v17_seed
  batch_id?: string;
}
RightsHistoryEntry = {
  revision: u64;
  at: string;
  source: RightsSource;
  changes: [{ field: RightsField; before: RightsFieldValue; after: RightsFieldValue }];
}
```

- `assets.rights.get`：参数 `{asset_id, fields?: RightsField[], include_history?: bool}`。隐藏资产或不存在返回 `not_found`；显式请求不可读字段返回 `out_of_scope`（`reason = "field_out_of_scope"`，`field`）；省略 `fields` 仅返回可读字段，`field_sources`/`history` 按可读字段过滤；`valid_until` 不可读时 `status = "unknown"`。
- `admin.rights.get`：参数 `{asset_id, include_history?: bool}`；返回全部字段/来源/可选历史（含 `batch_id`、来源、逐字段变化），不删除历史。
- `admin.rights.revise`：写命令，支持幂等键；参数 `{asset_id, expected_revision, updates: Record<RightsField, {known, value?}>, reason?}`。校验 `expected_revision`，不符返回 `stale_revision` 且 `details.current = {asset_id, revision, status, fields}`；无实际变化保持当前修订并返回当前视图（幂等键仍记录）；有变化时递增 `revision`、写 `asset_rights_history`（来源 `kind = admin`、`policy = rights_revise`、`reason`、逐字段前/后值）、写审计 `admin.rights.revise`（含前后值、字段、原因）、事件 `asset.rights_updated {asset_id, revision, changed_fields, reason}` 并递增 `index_generation`；返回 `RightsView`。
- `admin.rights.backfill`：写命令，支持幂等键与 `dry_run`；参数 `{dry_run?, atomic?, batch_id?, items: [{asset_id, expected_revision?, updates}]}`。`items` 非空且不超过批量上限（否则 `empty_batch`/`batch_too_large`）；`batch_id` 可省略（生成 UUID）或为 1–128 字符 `A-Za-z0-9._:-`（否则 `invalid_batch_id`）。**仅补当前 `known = false` 的字段**：当前已 known 的字段跳过并列入 `skipped_fields`，从不覆盖已知/已复核值；不存在的资产/失效 `expected_revision` 为逐项失败。结果 `{dry_run, atomic, batch_id, status, success_count, failure_count, items: [{asset_id, ok, error?, applied, status: updated|would_update|unchanged|would_unchanged|failed, changed_fields, skipped_fields?, revision?, rights?}]}`。每项实际变化写审计 `admin.rights.backfill`、事件 `asset.rights_backfilled {asset_id, batch_id, revision, changed_fields}` 与历史来源（`policy = rights_backfill`、`batch_id`），并递增 `index_generation`；`dry_run` 不写权威状态；`atomic=true` 且存在失败时事务整体回滚返回 `conflict`（`reason = "atomic_batch_aborted"`、`failures`）。
- `admin.rights.revert`：写命令，支持幂等键；参数 `{asset_id, expected_revision, to_revision, fields?, reason?}`。按 `asset_rights_history` 重放到 `to_revision`（`1..=current`；`to_revision` 超出返回 `invalid_request`，`expected_revision` 不符返回 `stale_revision` 带当前）；`fields` 省略回退全部 7 字段，提供时仅回退列出字段且不得为空。目标是未知的字段恢复为 `known=false`；未选择字段保持当前值。新修订追加历史（不删除旧历史），来源 `policy = rights_revert`、可带 `reason`，写审计 `admin.rights.revert`、事件 `asset.rights_reverted {asset_id, to_revision, revision, changed_fields, reason}`、递增 `index_generation`；无变化返回当前视图。错误：`invalid_request`、`not_found`、`stale_revision`、`out_of_scope`（数据读取字段受限）、`capability_required`（数据通道或档位不足）。

示例（`admin.rights.revise` 响应，节选）：

```json
{"asset_id":"018f4c2a-0000-7000-8000-000000000001","revision":2,"status":"valid","fields":{"license_scope":{"known":true,"value":"commercial"},"valid_until":{"known":true,"value":"2026-12-23T13:00:00Z"},"review_status":{"known":true,"value":"accepted"},"note":{"known":false}},"field_sources":{"license_scope":{"kind":"admin","principal_id":"local-admin","written_at":"2026-12-23T12:00:00Z","reason":"q4 review","policy":"rights_revise"}}}
```

### 8.57 独立读取访问控制：`admin.access.rule.*`

访问控制由独立授权数据决定，与普通 Collection、Tag、描述字段和元数据写策略相互独立；规则绑定主体 `(principal_kind, principal_id)`，同一主体的所有会话/适配器共享，admin 通道始终绕过。**未配置任何规则的主体保持 v1 全库读取**；主体一旦存在任意规则即默认拒绝，`allow` 规则并集，`deny` 优先于 `allow`。

**规则字段**：

```ts
AccessRuleView = {
  rule_id: string;
  principal_kind: "ai" | "human";
  principal_id: string;
  effect: "allow" | "deny";
  resource_scope: "all" | "asset_ids" | "placement_prefix";
  asset_ids?: string[];          // resource_scope=asset_ids，非空去重
  placement_prefix?: string;     // resource_scope=placement_prefix，规范绝对位置路径
  field_scope: "all" | "names";
  fields?: string[];             // field_scope=names，非空去重；白名单字段域见下
  collection_scope: "all" | "ids";
  collection_ids?: string[];     // collection_scope=ids，非空去重
  revision: u64;
  created_at: string;
  updated_at: string;
  updated_by: ActorRef;
}
```

字段域固定为 20 个访问字段名并校验非法名称（`invalid_request`，`reason = "unknown_field"`）：描述元数据 10 字段（`title`、`summary`、`description`、`category`、`series`、`applicable_scenes`、`avoid_scenes`、`notes`、`tags`、`relations`）、集合成员关系 `collections`、7 个权利字段（`source_credential`、`license_scope`、`valid_from`、`valid_until`、`responsible_party`、`review_status`、`note`）、派生输出 `machine_suggestions` 与 `ocr`。

**判定语义**：

- **资产可见**：对所有资源匹配的规则，存在 `allow` 且不存在 `field_scope = all` 的 `deny`。`field_scope = names` 的 `deny` 仅限制字段，不隐藏资产本身（资产元数据、预览和内容仍可读）；无 `allow` 不可见。
- **字段可读**：资产可见，且存在同时资源匹配并覆盖该字段的 `allow`（`field_scope = all` 或名称包含），且不存在同时资源匹配并覆盖该字段的 `deny`；`deny` 优先。`allow` 的字段子集仍使资产可见但只开放列出的字段。
- **集合可见**：对该主体，存在集合范围匹配的 `allow` 且无集合范围匹配的 `deny`（无规则主体全可见）。集合可见性独立于资源/字段规则；隐藏集合从 `collections.list`、`metadata.collections`、搜索过滤/facet、`analysis.coverage` 与事件中剔除，`member_count` 仅统计调用者可见的活跃成员。隐藏集合或隐藏成员资产写入返回 `not_found`/逐项失败，不泄露存在性。
- **资源范围匹配**：`all` 匹配任意资产/位置；`asset_ids` 精确匹配资产；`placement_prefix` 按位置路径段前缀匹配（根 `/` 匹配全部，`/team` 匹配 `/team` 及 `/team/...`，不匹配 `/teammate`）。
- **多规则**：`allow` 取并集、`deny` 覆盖所有匹配的 `allow`；同主体多个会话共享规则；规则按 `rule_id` 升序。
- 普通 Collection、Tag 和描述字段仍由元数据策略管理；改变标签/集合成员不改变访问范围；访问规则也不改变普通元数据写策略与三档能力。

**管理方法**（仅 admin；写命令支持幂等键，写审计与事件 `access.rules_changed`（`events.read` 对 data 会话隐藏全部 `access.*` 事件），递增 `settings.access_generation` 与 `index_generation`）：

- `admin.access.rule.list`：参数 `{principal_kind?, principal_id?}`；按 `rule_id` 升序返回 `{rules: AccessRuleView[], access_generation}`。
- `admin.access.rule.get`：参数 `{rule_id}`；不存在 `not_found`；返回 `AccessRuleView`。
- `admin.access.rule.set`：参数 `{rule_id?, expected_revision?, principal_kind, principal_id, effect, resource_scope, asset_ids?, placement_prefix?, field_scope, fields?, collection_scope, collection_ids?}`。`rule_id` 省略创建新 UUID；提供且已存在为更新，**更新必须带 `expected_revision`**（省略 `invalid_request`，`reason = "missing_field"`；不符 `stale_revision` 带 `current`）；提供但不存在则创建。校验 scope 与伴随字段互斥（`all` 不允许对应列表/前缀；`asset_ids`/`placement_prefix`/`names`/`ids` 必须提供非空合法值）、`fields` 必须是字段域名、`placement_prefix` 必须是合法位置路径、`principal_id` 1–128 字符。无实际变化返回当前规则且不递增代次/不写事件。返回 `{rule, created, access_generation, index_generation}`；审计 `admin.access.rule.set` 含前后规则。
- `admin.access.rule.delete`：参数 `{rule_id, expected_revision?}`；不存在 `not_found`；提供 `expected_revision` 不符返回 `stale_revision` 带当前；返回 `{rule_id, deleted: true, access_generation, index_generation}`；审计 `admin.access.rule.delete` 含被删规则。删除主体最后一条规则后该主体恢复全库读取。

**全路径落地**：

- 检索与 `find_similar`：隐藏资产在候选/计数/向量/词法前剔除；受限主体按可读字段重建词法文档（隐藏 `title`/`summary`/`description`/`tags`/机器建议/OCR 不参与匹配、卡片、摘要或命中理由；隐藏 `ocr` 不匹配 OCR；隐藏 `machine_suggestions` 不输出或用于语义；文本向量依赖字段被隐藏时该资产禁用文本向量路径；可见资产视觉向量仍可用）；`retrieval.coverage.total_active` 与各索引计数只计可读资产与可计数字段；`assets.find_similar` 对隐藏参考资产返回 `not_found`，候选集参考隐藏资产同样收敛为 `not_found`，隐藏结果不返回；游标绑定 `access_generation` 与主体范围，规则变更后旧游标失效（`invalid_cursor`）。
- `assets.get`：隐藏资产 `not_found`；字段/来源/元数据历史/集合/关系/机器建议按可读性裁剪；历史版本可读但字段仍按当前字段 ACL 过滤。
- `previews.get` / `previews.read` / `content.read`：隐藏资产 `not_found`，且在校验版本/帧/角色或写入、读取派生缓存前拒绝；`previews.read` 每次按 `preview_id` 对应资产与调用者当前权限复核（`preview_id` 不是跨主体授权令牌），隐藏资产不得因缓存命中而泄露；草稿预览保持会话归属。字段级 `deny` 不隐藏预览/内容字节。
- `facets.list` / `analysis.coverage`：只统计可读资产与可读字段；`coverage` 的 `authoritative_descriptions`/`authoritative_tags` 在字段不可读时 `{covered:0,total:0}`；`machine_suggestions` 与 OCR 隐藏时对应覆盖/部分序列归零或省略，语义/OCR 任务不把它们计入分母；隐藏 `collection_id` 返回 `not_found`；`asset_ids` 中隐藏资产不计入。
- `events.read`：data 会话隐藏 `access.*`；资产/集合/交付/任务引用不可见的事件丢弃，元数据/权利事件 `changed_fields`/`fields` 仅保留可读字段（过滤后为空则丢弃），集合事件 `added`/`removed` 仅保留可见资产；隐藏事件不会阻塞游标推进（客户端可推进到 `next_seq`/`latest_seq`，`has_more` 表示仍有可见页剩余）。
- `jobs.get` / `jobs.list`：保留既有任务可见性（own 或 library_visible）；`jobs.get` 的 `ImportCommit`/`AnalysisBatch`/`ExportAssets` 结果按可见资产过滤并重算计数/截断标记，`SaveAs` 隐藏新资产或来源资产时隐藏结果；任务历史详情中的隐藏资产引用被移除。`jobs.cancel` 的已发布输出摘要同样不泄露隐藏资产引用。
- `deliveries.list` / `deliveries.get`：沿用既有 owner/library_visible 可见性；受限查看者仅看到含可见资产的交付，`DeliverySummary.item_count`/`output_count`/`total_bytes` 只计可见项，含隐藏项的交付不返回与磁盘不一致的摘要（过滤发生时 `manifest_sha256`/`manifest_size_bytes` 省略）；`manifest_json` 的 `items` 仅保留可见资产；全部项隐藏时按不可见处理（`not_found`/列表省略）。
- `assets.export`：提交时逐项校验可读（隐藏项 `not_found` 且不泄露）；任务所有者按原主体（admin 或会话主体，会话撤销仍按原主体当前规则）在发布前重新校验资产可见，规则变更/资产移出范围时任务失败为 `asset_out_of_scope` 且不发布目标文件、不写半成品；交付记录同上述查看过滤。
- 写操作：数据会话对隐藏资产执行元数据/内容/生命周期/移动/帧结构/恢复/候选写回等返回 `not_found`（在版本/修订检查前）；对可读资产写入不可读字段返回 `out_of_scope`（`reason = "field_out_of_scope"`）且先于字段策略校验，字段策略仍独立生效；移动/恢复/导入/另存目标位置不在允许资源范围时拒绝（`out_of_scope`，`reason = "placement_out_of_scope"`，`field = "placement.path"`）；候选集解析隐藏资产为 `state = "unauthorized"`、`available = false` 且不返回摘要/版本/修订，候选预览隐藏资产 `not_found`，候选写回隐藏资产 `not_found`；标签/集合成员变化不改变访问范围。
- 幂等重放：受限主体的元数据写/候选写回幂等重放结果按当前访问裁剪元数据视图与隐藏字段；导出重放结果过滤不可读条目；管理写方法仅 admin。`admin` 通道完整读取不受规则限制。

### 8.58 事件、幂等与权限补充

- 新增事件类型：`asset.rights_updated`、`asset.rights_backfilled`、`asset.rights_reverted`、`access.rules_changed`（后者及其细节不对 data 会话暴露）。
- 新增审计命令：`admin.rights.revise`、`admin.rights.backfill`、`admin.rights.revert`、`admin.access.rule.set`、`admin.access.rule.delete`；`admin.rights.get`/`admin.access.rule.get`/`list` 为只读管理读取（不写业务审计，由 admin 通道读记录约定处理）。
- `assets.rights.get` 属于 `read_only` 普通方法（data/admin），受字段 ACL 约束；`admin.rights.*` 与 `admin.access.rule.*` 仅 admin 通道，写方法要求幂等键支持；数据会话调用返回 `capability_required`。
- 受限主体使用 `access_generation` 使既有搜索/相似检索游标失效；规则生效即时（删除/回收站/换版/权限与规则变化在下一查询生效），无需等待派生索引重建。

### 8.59 格式能力与内容定位查询：`content.formats`、`content.inspect`、`content.units`、`content.read_unit`、`content.preview`

阶段 5.1 新增 5 个只读方法（全部 data/admin，最低档位 `read_only`，忽略幂等键）。所有方法先按独立读取访问控制校验资产可见性：隐藏资产统一 `not_found`（不泄露存在性）；文档/压缩包内容文本属于可读资源范围，字段级 deny 不隐藏内容。读取与懒重建在事务外解析，派生写入不改变权威状态。

**`content.formats`**：参数 `{}`。结果 `ContentFormatsResult { formats: ContentFormatInfo[], asset_classes: ContentClassInfo[] }`。

```ts
type ContentFormatsResult = {
  formats: {
    format_id: string;                  // png | aseprite_json | texture_packer_json | libgdx_atlas | spine_atlas |
                                        // godot_tres | unity_meta | plain_text | json_document | markdown |
                                        // csv | tsv | srt | webvtt | ass | html | svg | pdf | zip |
                                        // mp4 | mov | webm | mkv | avi | ogg | wav | mp3 | flac | m4a | aac |
                                        // gltf_json | glb | obj | spine_skeleton | live2d_model3 | spine_skel | moc3 | fbx | blend | opaque
    display_name: string;
    asset_class: AssetClass;            // 注册类别
    subtype?: string;
    supported_versions: string[];       // 实际支持版本/范围（如 ["1.4","1.5","1.6","1.7","2.0"]）
    extensions: string[];
    mime_types: string[];
    parser: { id: string; version: string };
    capabilities: { parse: boolean; preview: boolean; frames: boolean; locations: boolean; export_source: boolean };
    tools: { id: string; required: boolean; available: boolean; version?: string }[];
    limitations: string[];
    renderers?: { id: string; version: string; asset_subtype: string; available: boolean; fallback?: string }[];
  }[];
  asset_classes: {
    class_id: string; label: string; supported: boolean; frame_based: boolean;
    description: string; formats: string[]; // 阶段 5.3 supported 含 static_image/frame_sequence/document/timed_media/model/bundle/opaque
  }[];
};
```

工具可用性在调用时不持数据库锁探测并返回实际版本（`pdftotext`、`unzip`、`ffmpeg`、`ffprobe`）；缺少工具不使格式不可发现，`available=false` 且对应资产 `parse_state = tool_missing`。阶段 5.2A 起 `timed_media` 类别为 `supported`，登记 `mp4`/`mov`/`webm`/`mkv`/`avi`/`ogg`/`wav`/`mp3`/`flac`/`m4a`/`aac`，均列 `ffmpeg`/`ffprobe` 工具实际版本与限制。阶段 5.3 起 `model` 类别为 `supported`，登记 `gltf_json`/`glb`/`obj`/`spine_skeleton`/`live2d_model3`（`parse/preview=true`）及独立二进制包 `spine_skel`/`moc3`/`fbx`/`blend`/`pmx`（仅识别与头部报告，`parse/preview=false`）；`static_image` 登记 `png`/`jpeg`/`psd`，`frame_sequence` 增加 `tpsheet`，`renderers` 列出主渲染器（当前环境可用性、降级渲染器 `shiori-texture-thumb`）与始终可用的贴图缩略渲染器；模型预览与 `content.*` 扩展见 §8.64。

**`content.inspect`**：参数 `ContentInspectParams { asset_id, version_id?, include_units?: bool, units_limit?: u32 (1–200，默认 50), units_cursor?: string }`。结果（阶段 5.2B 扩展）：

```ts
type ContentInspectResult = {
  asset_id: string;
  version_id: string;
  capability: ContentCapabilityView;    // 明确能力：supported、asset_class、format_id/version/subtype、parse/preview 状态、
                                        // supported_versions、limitations、tools、preview_via?（帧资产为 "previews.get"）、message
  profile: ContentProfileView;          // format_id/format_version?/subtype?、parser_id/parser_version、parse_state、
                                        // preview_state、statistics(JSON 对象)、warnings[]、dependencies[]、tools[]、created_at/updated_at
  units_summary: { total: u32; text_units: u32; kinds: { [kind: string]: u32 } }; // 时间媒体可含 subtitle_cue/transcript_segment/ocr_frame
  tracks?: TimedTrackView[];             // 时间媒体探测轨道
  timed_index?: MediaIndexStatusView;    // 时间媒体索引状态：version_id/asset_id/status/source_digest/job_id?/statistics/warnings/tools/updated_at/checkpoints[]
  units?: ContentUnitsPage;             // include_units=true 时按 units_limit/cursor 返回首页
  tracks?: TimedTrackView[];            // 阶段 5.2A：timed_media 轨道列表；非 timed 省略
  model?: ContentModelSummary;          // 阶段 5.3：模型摘要（family、统计、依赖、材质/动作/皮肤/表情/动作组/贴图列表、readable/renderable/render_state）；非模型省略
};
```

`parse_state` 取 `parsed`/`partial`/`unsupported`/`tool_missing`/`failed`；`preview_state` 取 `ready`/`partial`/`unsupported`/`tool_missing`/`failed`。PNG 帧资产无存储 profile，按版本事实合成 `format_id = "png"`、`subtype = frame mode`、`parser_id = "shiori-png-frames"`，能力指向 `previews.get`；未知格式 profile 为 `opaque` 且 `parse_state = unsupported`。模型格式的 `preview_via = "previews.model"`（独立二进制模型包为 `content.preview`），`capability.preview_state` 与 `profile.preview_state` 反映当前主渲染器可用性/贴图降级（如 `SHIORI_DISABLE_MODEL_RENDERER=1` 降为 `partial`/`unsupported`）；模型 `render_state` 字段见 §8.64。profile 缺失（如恢复清空派生后）在读取时按权威不可变文件包重建并写回派生表。依赖缺失在导入阶段为逐项错误，已入库 profile 的 `dependencies[]` 记录 `{kind, path, present, file_role?, file_ordinal?}`。

**`content.units`**：参数 `ContentUnitsParams { asset_id, version_id?, kind?, limit?: u32 (1–200，默认 50), cursor? }`。结果 `ContentUnitsPage { asset_id, version_id, items: ContentUnitView[], total, has_more, next_cursor? }`，按 `order_index ASC, unit_id ASC` 排序；游标不透明并绑定库、资产版本、`kind` 与 `limit`，不匹配 `invalid_request`（`reason = "invalid_cursor"`）。`ContentUnitView`：

```ts
type ContentUnitView = {
  unit_id: string;                      // 确定性 cu_<24 hex>，绑定版本/顺序/定位符
  kind: string;                         // heading | paragraph | table_cell | subtitle_cue | text | title | description | archive_entry 等
  order_index: u32;
  file_role: FileRole;
  ordinal?: u32;
  relative_path?: string;
  locator: object;                      // 稳定定位符 JSON（见 §8.60）
  text_preview?: string;                // 前 256 字符
  text_length: u32;                     // Unicode 标量数
  text_sha256?: string;                 // 完整单元文本摘要
  track_id?: string;                    // 时间媒体轨道 ID（subtitle_cue/transcript_segment/ocr_frame）
  start_ms?: u64;                       // 时间媒体单元起始毫秒
  end_ms?: u64;                         // 时间媒体单元结束毫秒
};
```

**`content.read_unit`**：参数 `ContentReadUnitParams { asset_id, version_id?, unit_id, offset?: u32 (Unicode 标量起始，默认 0), max_chars?: u32 (1–65536，默认 4096) }`。结果 `ContentReadUnitResult { asset_id, version_id, unit_id, kind, locator, file_role, ordinal?, relative_path?, offset, chars_returned, total_chars, truncated, text, text_sha256? }`。`offset > total_chars` 为 `invalid_request`（`field = "offset"`，`reason = "out_of_range"`）；`offset == total_chars` 返回空文本且 `truncated = false`；`truncated = offset + chars_returned < total_chars`。单元不存在/版本不属于资产/不可见统一 `not_found`。

**`content.preview`**：参数 `ContentPreviewParams { asset_id, version_id?, unit_id?, page?, time_ms?, max_chars?: u32 (1–65536，默认 4096), limit?: u32 (1–200，默认 50), kind?: ContentPreviewKind, selector?: ModelPreviewSelector }`。阶段 5.3 模型资产接受 `kind = "model"` 或省略 `kind`；`selector` 仅模型资产可用（见 §8.64），对非模型提供 `selector` 返回 `invalid_request`（`field = "selector"`，`reason = "selector_not_supported"`）。返回受控预览摘要，不含主动内容、脚本或原始 HTML/SVG：

```ts
type ContentPreviewResult = {
  asset_id: string;
  version_id: string;
  format_id: string;
  subtype?: string;
  parse_state: ContentParseState;
  preview_state: ContentPreviewState;
  kind: "document_text" | "table" | "subtitles" | "archive_entries" | "timed_timeline" | "model" | "unsupported";
  title?: string;
  text?: string;                        // 保留字段；当前摘要主要放在 blocks/sheets/cues/entries
  blocks?: { unit_id?: string; kind: string; locator: object; page?: u32; text: string }[];
  sheets?: { name: string; columns: u32; rows: string[][]; truncated: boolean }[];
  cues?: { unit_id?: string; locator: object; start_ms: u32; end_ms: u32; text: string }[];
  entries?: { path: string; directory: boolean; size_bytes: u64; compressed_size?: u64; compression?: string; text?: string }[];
  timed?: ContentTimedTimeline;         // kind="timed_timeline" 时给出轨道/时长摘要与 preview_via="previews.timed"
  model?: ContentModelPreview;          // kind="model" 时给出模型摘要 + previews 引用（摘要字段直接展开，不内嵌图片）
  truncated: boolean;
  warnings: ContentWarning[];
  capability: ContentCapabilityView;
};
```

`unit_id` 指定时仅返回该单元（不存在 `not_found`）；`page` 过滤带 `locator.page` 的文档单元；`time_ms` 选择包含该时刻的 subtitle cue（`start_ms <= time_ms < end_ms`，零时长时相等）。帧资产/不支持格式返回 `kind = "unsupported"` 与能力信息（帧预览走 `previews.get`）；模型资产返回 `kind = "model"`、`model = { family, format_id, format_version?, statistics, dependencies, materials, actions, skins, expressions, motion_groups, textures, readable, renderable, render_state, previews[] }`（`previews[]` 元素 `{ preview_id, kind, selector, renderer, fallback? }`，生成/复用缓存并在 `derived_outputs` 登记，不内嵌图片；隐藏资产统一 `not_found`；模型 `render_state` 与禁用/失败语义见 §8.64）；`timed_media` 返回 `kind = "timed_timeline"`、`timed = { duration_ms?, tracks: TimedTrackView[], preview_via: "previews.timed", audition_via: "content.audition", timed_index?, unit_counts[] }`，不返回原始大媒体，工具缺失/探测失败仍返回能力与状态；省略 `unit_id`/`time_ms` 时仅返回时间线摘要，提供 `unit_id` 时校验该可见单元并返回其文本块（含 `unit_id`/`kind`/`locator`/`text`），提供 `time_ms` 时按单元 `start_ms <= time_ms < end_ms`（零时长相等）过滤并返回对应文本块，`limit`/`max_chars` 与 `truncated` 按通用规则生效；OCR 单元继续受 `ocr` 字段读取门控；PDF 缺工具时 `kind = "document_text"`、空 `blocks`、`preview_state = tool_missing` 与 `tool_missing` 警告。阶段 5.2A 不提供音频试听方法；`content.audition`（音频试听片段 manifest+缓存）明确留给阶段 5.2B。输出总字符受 `max_chars` 约束并置 `truncated = true`，单块/单条摘录另有上限。

错误：`not_found`（不可见资产/版本/单元）、`invalid_request`（参数类型/范围、无效游标、`offset` 越界）、`rate_limited`（会话内容配额若有）、`capability_required`、`unauthenticated`。

`content.formats` 成功示例（节选）：

```json
{"protocol_version":"1","id":"r60","ok":true,"result":{"formats":[{"format_id":"csv","display_name":"CSV table (RFC 4180)","asset_class":"document","subtype":"csv","supported_versions":["rfc4180"],"extensions":["csv"],"mime_types":["text/csv"],"parser":{"id":"shiori-csv","version":"1"},"capabilities":{"parse":true,"preview":true,"frames":false,"locations":true,"export_source":true},"tools":[],"limitations":["cells are located by sheet, row and column indices"]}],"asset_classes":[{"class_id":"document","label":"Document","supported":true,"frame_based":false,"description":"Text, table, subtitle, HTML, SVG and PDF documents with locatable units.","formats":["plain_text","json_document","markdown","csv","tsv","srt","webvtt","ass","html","svg","pdf"]}]}}
```

`content.inspect` 成功示例（CSV）：

```json
{"protocol_version":"1","id":"r61","ok":true,"result":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","capability":{"supported":true,"asset_class":"document","format_id":"csv","subtype":"csv","parse_state":"parsed","preview_state":"ready","supported_versions":["rfc4180"],"limitations":["cells are located by sheet, row and column indices"],"tools":[],"message":"format parsed with locatable content"},"profile":{"format_id":"csv","format_version":null,"subtype":"csv","parser_id":"shiori-csv","parser_version":"1","parse_state":"parsed","preview_state":"ready","statistics":{"row_count":3,"column_count":2},"warnings":[],"dependencies":[],"tools":[],"created_at":"2026-12-23T10:00:00Z","updated_at":"2026-12-23T10:00:00Z"},"units_summary":{"total":4,"text_units":4,"kinds":{"table_cell":4}}}}
```

`content.preview` 成功示例（SRT，`time_ms = 1500`）：

```json
{"protocol_version":"1","id":"r62","ok":true,"result":{"asset_id":"018f4c2a-0000-7000-8000-000000000003","version_id":"018f4c2a-0000-7000-8000-000000000004","format_id":"srt","subtype":"srt","parse_state":"parsed","preview_state":"ready","kind":"subtitles","title":null,"blocks":[],"sheets":[],"cues":[{"unit_id":"cu_0123456789abcdef01234567","locator":{"kind":"cue","index":1,"start_ms":1000,"end_ms":2000,"timecode_start":"00:00:01,000","timecode_end":"00:00:02,000"},"start_ms":1000,"end_ms":2000,"text":"alpha first cue"}],"entries":[],"truncated":false,"warnings":[],"capability":{"supported":true,"asset_class":"document","format_id":"srt","subtype":"srt","parse_state":"parsed","preview_state":"ready","supported_versions":["srt"],"limitations":["cue locators carry millisecond start/end times"],"tools":[],"message":"format parsed with locatable content"}}}
```

失败示例（不可见资产）：

```json
{"protocol_version":"1","id":"r63","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}
```

### 8.60 定位符规范（`locator_json`）

内容单元定位符是规范化 JSON 对象，字段稳定且随文本版本不可变：

- 文本/Markdown：`{kind: "paragraph"|"heading", index, level?(heading), line_start/line_end, byte_start/byte_end, char_start/char_end}`（解码后 UTF-8 字节偏移与 Unicode 标量偏移）；HTML/SVG：`{kind: "element"|"text_element", tag, index, depth?, id?, heading_level?, x?, y?}`。
- 表格（CSV/TSV）：`{kind: "cell", sheet, row, column, row_number, column_number, cell}`（`sheet` 为 `default`，`cell` 为 `A1` 形式）。
- 字幕（SRT/WebVTT/ASS）：`{kind: "cue", index, block_index?, start_ms, end_ms, timecode_start, timecode_end, identifier?, style?, actor?, layer?}`；时间媒体侧载/内嵌字幕 cue 另含 `source: "sidecar"|"embedded"`、`format`、`track_id` 与可选 `relative_path`（侧载字幕直接写入定位符，便于精确定位文件）。
- 时间媒体转写分段：`{kind: "transcript_segment", chunk_key, track_id, start_ms, end_ms, index, language?}`（文本为片段文本；`chunk_key = "{track_id}:{start_ms}-{end_ms}"`）。
- 时间媒体画面 OCR：`{kind: "ocr_frame", frame_key, track_id, start_ms, end_ms, regions: [{text, region, confidence?}]}`（`unit_kind = "ocr_frame"`，文本为各区域换行拼接）。
- PDF：`{kind: "page", page(1 起始), paragraph, extractor: "pdftotext", extractor_version}`（基于提取文本缓存，非源字节切片）。
- 压缩包：`{kind: "entry", path, entry_index, directory}`。
- 字段可省略（无值时不输出）；对象键按规范化 JSON 规则排序后存储；相同版本的解析重建得到相同定位符与 `unit_id`。

### 8.61 时间媒体采样计划与定时预览：`previews.timed`

阶段 5.2A 新增共享时间媒体采样模型与只读方法 `previews.timed`（data/admin，最低档位 `read_only`，忽略幂等键）。所有方法在读取前按独立访问控制校验资产可见性：隐藏/已清除资产统一 `not_found`；资产为 `trashed` 时按显式 ID 允许读取；`purged`/不存在/版本不属于资产统一 `not_found`；不持数据库锁执行 `ffprobe`/`ffmpeg`/渲染。

**共享 DTO**：

```ts
type Rational = { num: u64; den: u64 }; // den > 0；响应/计划中按最简约分

type TimedSamplingSpec = {
  track_id?: string;            // 省略取第一条视频轨
  start_ms: u64;                // 左闭
  end_ms: u64;                  // 右开；必须 > start_ms
  sample_rate_hz: Rational;     // 采样率（Hz），分子分母均 > 0
  playback_fps?: Rational;      // 可选播放 FPS 提示（可省略）
};

type TimedPlanTarget = {
  index: u32;                   // 0 起始目标序号
  frame_key: string;            // 目标槽位键 s00…
  target_time: Rational;        // 目标时刻（毫秒，最简有理数）
  target_time_ms: number;       // 同一时刻的有限浮点表示
};

type TimedSamplingPlan = {
  version_id: string;
  track_id: string;             // 解析后的视频轨 ID（v0…）
  time_base: Rational;          // 轨道秒/滴答
  spec: TimedSamplingSpec;      // 规范化并填入 track_id 的规格
  start_ms: u64; end_ms: u64;
  target_count: u32;            // 1..=1024
  targets: TimedPlanTarget[];
  mapping_policy: "display_interval_clamp_edges";
  extractor: { id: "shiori-ffmpeg-frame"; version: "1" };
  tools: { id: string; version: string }[]; // 实际 ffmpeg/ffprobe 版本
};

type TimedTrackView = {
  track_id: string;             // v0/a0/s0/d0… 按同类流顺序稳定分配
  stream_index: u32;
  kind: "video" | "audio" | "subtitle" | "data";
  codec: string;
  codec_tag?: string;
  time_base: Rational;
  start_pts: i64;
  duration_pts?: i64;
  duration_ms?: u64;            // 流时长缺失时回退容器时长并产生 warning
  frame_rate?: Rational;
  width?: u32; height?: u32;
  sar?: Rational;               // 样本宽高比（仅记录，不重采样源像素）
  rotation?: i32;               // 容器显示矩阵旋转（归一化 0/90/180/270；非四分之一圈按 0 并写 unsupported_rotation 警告；90 逆时针、270 顺时针，与 FFmpeg autorotate 一致）
  display_width?: u32; display_height?: u32; // SAR 逻辑尺寸（旋转后交换）
  language?: string;
  metadata: object;
};
```

**目标生成与帧映射（共享纯函数规则，预览/导出/另存一致）**：

- 目标数为 `ceil((end_ms - start_ms) * sample_rate.num / (1000 * sample_rate.den))`，必须为 `1..=1024`；超过返回 `invalid_request`（`field = "timed.sample_rate_hz"`/对应请求字段，`reason = "timed_target_limit_exceeded"`，`max_targets = 1024`）。`start_ms >= end_ms` 返回 `invalid_request`（`reason = "out_of_range"`）；零分子/分母返回 `invalid_request`（`reason = "invalid_rational"`）。目标时刻 `T_i = start_ms + i * 1000 * den / num`（毫秒，`i = 0..target_count-1`，严格 `< end_ms`，左闭右开）；计算使用整数/有理数交叉相乘，不受浮点误差影响；响应同时给最简 `target_time` 与 `target_time_ms`。
- 源帧来自 `ffprobe -show_frames` 输出顺序：每帧记录稳定 `frame_key = f{decode_index:04}`、`decode_index`（0 起始）、`source_pts_ticks`、可选时长与关键帧标记；显示顺序按 `(source_pts_ticks, decode_index)` 排序，帧显示区间为 `[pts_i - start_pts, pts_{i+1} - start_pts)`（最后一帧用时长或轨道/容器时长；无后续信息时延续到最后一个目标）。目标时刻按轨道 `time_base` 转换为滴答有理数，选择 `pts <= T < next_pts` 的源帧；早于首帧/晚于末帧夹取到首/末帧（`mapping_policy = "display_interval_clamp_edges"`）；VFR 与重复时间戳按显示区间映射，不按平均 FPS 猜测；多个目标映射同一源帧时各自保留独立目标槽位与 `frame_key`。目标时刻/时间基换算与源 PTS 比较使用受限整数算术，溢出返回稳定 `invalid_request`（目标时刻超界 `reason = "out_of_range"`，源帧时间戳异常 `reason = "invalid_timed_media"`）。
- 显示几何：输出画布按容器旋转烘焙（90/270 交换宽高，180 翻转，90 为逆时针），SAR 仅记录并用于逻辑 `display_width/display_height`，不重采样源像素；预览与导出共用同一几何/旋转函数。像素摘要为旋转烘焙后的输出画布 RGBA8 摘要（按 §9.3 行主序 SHA-256）。

**`previews.timed` 参数与结果**：

```ts
type PreviewsTimedParams = {
  asset_id: string;
  version_id?: string;
  track_id?: string;
  kind?: "filmstrip" | "contact_sheet"; // 默认 "filmstrip"
  start_ms: u64;
  end_ms: u64;
  sample_rate_hz: Rational;
  columns?: u32;                        // 仅 contact_sheet，1–16，默认 4；filmstrip 不允许
  background?: "checkerboard" | "light" | "dark"; // 默认 checkerboard
  inline?: boolean;                     // true 时结果附带 inline InlinePreview
};

type PreviewsTimedResult = {
  preview: PreviewManifest;
  inline?: InlinePreview;
};
```

- `PreviewManifest` 兼容扩展：`processor = {id:"shiori-timed-preview", version:"1"}`，新增可选 `timed: {track_id, time_base, spec, plan, columns, mapping_policy, extractor, tools}`；每帧 `frame_key = s00…`、`label = index+1`、`time_ms`/`target_time`/`target_time_ms`、`source_pts_ticks`、`source_pts_time_base`、`source_frame_key`、`decode_index`、`pixel_sha256`（输出帧画布摘要）、`source_rect = {0,0,output_width,output_height}` 与 `preview_rect`（联络表/帧条单元）；旧 PNG 预览清单字段不变且兼容读取。预览 PNG 为带编号（1..N）的帧条/联络表，布局/底色/编号复用内置 `shiori-frame-preview` 布局规则；缓存键含版本/源 Blob/轨道几何、计划与映射、背景、列数、布局、处理器标识与工具实际版本；生成时写入 `derived/previews/<preview_id>.png` 与派生索引，`previews.read` 按 `preview_id` 读取缓存（`pv_`）；缓存缺失时按清单从不可变源重抽重建（派生暂停时返回 `conflict`）。
- 抽取与预算：预览、定时导出与定时另存共用受控 FFmpeg 单次批量流式抽取，逐帧旋转/摘要/渲染后立即释放源帧 RGBA（同一源帧多目标复用已编码 PNG 或合成结果），不把全部源帧保留在内存；每个任务按唯一源帧累计原始解码字节受 512 MiB（`536,870,912` 字节）上限控制，超限在抽取前返回 `invalid_request`（`details.reason = "timed_decode_budget_exceeded"`，附 `max_bytes`、`required_bytes`、`unique_frames`）。多帧预览画布受 §8.16 多帧上限（最大边 32,768、总像素 64×1024×1024）约束，超限返回 `invalid_request`（`reason = "pixel_limit_exceeded"`）；默认 12×1080p 帧条可生成，单帧预览仍沿用严格单帧上限。`attached_pic` 封面流不参与视频轨分配或采样；`rotation` 仅接受归一化 0/90/180/270，其余角度按 0 并写 `unsupported_rotation` 警告。
- 错误：隐藏/不存在/版本不属于资产 `not_found`；非法参数范围/轨道/类型 `invalid_request`（`field` 指向 `start_ms`/`end_ms`/`sample_rate_hz`/`track_id`/`kind`/`columns`，`reason` 如 `out_of_range`/`invalid_rational`/`timed_target_limit_exceeded`/`track_not_found`/`unsupported_preview_kind`/`timed_decode_budget_exceeded`/`pixel_limit_exceeded`）；未知轨道 `track_not_found`；无视频轨/指定非视频轨 `unsupported_type`（`details.reason = "no_video_track"`）；工具缺失 `unsupported_type`（`details.reason = "tool_missing"`, `tool` 为 `ffprobe` 或 `ffmpeg`，任一缺失均为 `tool_missing`）；媒体损坏 `invalid_request`（`details.reason = "invalid_timed_media"`）或帧抽取失败 `invalid_request`（`reason = "frame_extraction_failed"`）。

阶段 5.2A 不实现音频试听（`content.audition`）、转写/字幕/OCR/时间片段向量检索和长任务检查点调度，均留待阶段 5.2B；`media_checkpoints` 与 `content_units` 的 `track_id`/`start_ms`/`end_ms` 列已就绪。

### 8.62 受控试听：`content.audition`

阶段 5.2B 新增只读方法（data/admin，最低档位 `read_only`，忽略幂等键）。参数 `ContentAuditionParams { asset_id, version_id?, track_id?, start_ms, end_ms?, duration_ms?, sample_rate_hz?: u32 (8000–48000，默认 16000), channels?: 1|2 (默认 1), inline?: bool (默认 true) }`：`end_ms` 与 `duration_ms` 二选一（同时提供须一致），省略时取轨道末尾与 30 秒上限的较小可用区间；`[start_ms, end_ms)` 必须位于音频轨时长内且长度 ≤ 30000 ms（超长 `invalid_request`，`field = "end_ms"`，`reason = "clip_too_long"`；越界 `reason = "out_of_range"`）。`track_id` 省略取第一条音频轨（无音频轨 `unsupported_type`，`reason = "no_audio_track"`；非时间媒体 `unsupported_type`，`reason = "unsupported_asset_class"`；轨道不存在 `invalid_request`，`reason = "track_not_found"`；`ffmpeg` 缺失 `unsupported_type`，`reason = "tool_missing"`）。隐藏/已清除资产统一 `not_found`。

结果 `ContentAuditionResult { asset_id, version_id, track_id, format: "wav", sample_rate_hz, channels, start_ms, end_ms, duration_ms, mime: "audio/wav", byte_length, sha256, cache_key, processor: {id: "shiori-ffmpeg-audition", version: "1"}, tools: TimedToolRef[], data_base64? }`。受控 FFmpeg 在数据库锁外抽取 PCM s16le WAV（16 kHz 默认单声道），缓存键包含资产/版本、源 Blob 摘要、轨道身份/时间基、范围、采样参数、处理器与工具实际版本，缓存文件写入派生目录并在 `derived_outputs`（`output_kind = "audition"`）记录摘要/清单；缓存命中时同时校验缓存文件并补齐/更新 `derived_outputs`，文件缺失或损坏则重新抽取；`inline = false` 时仅返回摘要与 `cache_key`（后续可按相同请求复读缓存）。失败不留下半成品缓存；相同参数命中缓存返回一致 `sha256`/`cache_key`。

```json
{"protocol_version":"1","id":"r69","ok":true,"result":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","track_id":"a0","format":"wav","sample_rate_hz":16000,"channels":1,"start_ms":0,"end_ms":1500,"duration_ms":1500,"mime":"audio/wav","byte_length":48044,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","cache_key":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","processor":{"id":"shiori-ffmpeg-audition","version":"1"},"tools":[{"id":"ffmpeg","version":"6.1"},{"id":"ffprobe","version":"6.1"}],"data_base64":"UklGR..."}}
```

### 8.63 媒体索引与字幕/转写/OCR 单元：`admin.media_index.submit`、`media_index` 任务与时间线

- **后台任务 `media_index`**：`jobs.list`/`jobs.get` 增加 `kind = "media_index"`，结果 `JobResult::MediaIndex(MediaIndexJobResult { asset_id, version_id, status: "done"|"partial"|"failed"|"skipped", source_digest, tool_missing, stages: [{stage, status, units, frames, warnings}], statistics, warnings, checkpoints: MediaIndexCheckpointView[] })`。时间媒体导入或替换提交在权威事务内自动安排任务，重复提交/幂等复用活跃任务或同源 `done` 状态；后台 worker 为缺少 `media_index_state` 的活跃时间媒体补齐任务（恢复/重建后懒重建），不阻塞导入或查询。阶段为 `subtitles_sidecar`（`role = subtitle` 的 SRT/WebVTT/ASS 解析为 `subtitle_cue` 单元，`track_id = sub<ordinal>`，cue 定位符直接含 `relative_path`）、`subtitles_embedded`（FFmpeg 抽取内嵌字幕轨为 cue，`track_id = s<n>`）、`frames`（故事板帧采样优先关键帧：有 `keyframe` 帧时至多 `MAX_SAMPLE_FRAMES = 24` 内优先关键帧，再以均匀间隔帧补齐，无关键帧标记时回退均匀采样；抽取 PNG 缓存并更新 `media_frames.pixel_sha256`/`png_cache_key`/`sample_roles_json` 含 `storyboard`/`ocr`/`visual`，写入 `derived_outputs`）与 `audio_waveform`（30 秒窗口、64 桶峰值，`derived_outputs` `output_kind = "waveform"`）。每阶段/轨道/帧批写 `media_checkpoints`（`partial`/`done`/`failed`、`cursor_json` 含恢复摘要/下一位置/源摘要/工具版本，`output_digest`）；重启/重试核对源 Blob、工具版本与轨道身份后从检查点续跑；媒体帧派生行缺失时按不可变源重新探测帧。`jobs.cancel` 在阶段/批边界（含最后音频阶段与写终态前）协作取消，保留已完成检查点/派生，不写 `done` 状态；终态 `done` 仅在全部阶段完成且未取消时写入；取消/崩溃后重跑从检查点恢复且不会保留幽灵 `done`；`tool_missing` 记录告警并跳过工具阶段，侧载字幕与源读取/导出仍可用；阶段结果/检查点/告警可通过 `content.inspect.timed_index` 与 `content.preview.timed` 观察。`media_index_state` 记录 `pending`/`partial`/`done`/`failed`，`source_digest` 为源 Blob 摘要。
- **`admin.media_index.submit`**：仅 admin；写命令，支持幂等键与审计（`admin.media_index.submit`）。参数 `MediaIndexSubmitParams { asset_id, version_id?, force?: bool }`（非时间媒体 `invalid_request`，`reason = "unsupported_asset_class"`；不存在/清除 `not_found`）。结果 `MediaIndexSubmitResult { job_id, asset_id, version_id, reused }`；已有同版本活跃任务或同源 `done`（且 `force = false`）时复用并返回 `reused = true`；`force = true` 在同一事务内处理活跃任务/检查点：若已有活跃任务则复用该任务（`queued` 时原子重置进度与载荷为强制重跑，`running` 时不再创建第二活跃任务），否则清理该版本检查点、帧采样摘要与媒体派生输出、置 `media_index_state = pending` 后入队，重跑各阶段并幂等覆盖单元；显式指定非当前版本时按该不可变版本重建其派生索引，不影响当前版本检索。
- **字幕/转写/OCR 单元**：内容单元种类新增 `subtitle_cue`（`track_id`/`start_ms`/`end_ms`/cue 定位符/文本/来源）、`transcript_segment`（转写结果，`chunk_key = "{track_id}:{start_ms}-{end_ms}"`，provider 身份写入 `metadata_json`，仅当当前生效转写 provider 身份匹配时可见）与 `ocr_frame`（媒体帧 OCR，`track_id`/`start_ms`/`end_ms`/`frame_key`/`regions`，按当前 OCR provider 与 `ocr` 字段权限可见）；均随版本清理旧版派生，进入搜索文档重建并可由 `content.units`/`content.read_unit`/`content.preview` 读取。同版本/种类的字幕、转写与 OCR 单元按固定种类顺序、轨道、时间与规范化定位符局部确定性排序并派生稳定 `unit_id`/`order_index`；重跑或 `force` 不导致顺序/ID 膨胀，不同版本与单元种类互相隔离。时间媒体画面分析的单元/结果/向量键以 `(track_id, frame_key)` 组合标识（`"{track_id}:{frame_key}"`），OCR 定位符保留原始 `frame_key` 与 `track_id`，多视频轨互不串扰。转写任务响应校验严格（`segments[{start_ms,end_ms,text}]` 位于请求分块内、有序不重叠、文本/数量限额；可选 `language`；未知字段/越界/类型错误返回 `provider_invalid_schema`）。

### 8.64 模型预览：`previews.model` 与模型选择器

阶段 5.3 新增只读方法 `previews.model`（data/admin，最低档位 `read_only`，忽略幂等键）及共享模型预览 DTO；隐藏/已清除资产统一 `not_found`，`trashed` 显式 ID 可读；解析与渲染在事务/全局锁外进行，最多写入派生预览缓存与 `derived_outputs`（不修改权威状态）。模型仅服务 `model` 类别，其他类别返回 `unsupported_type`（附带 `asset_class` 与 `preview_method`：帧资产 `previews.get`、时间媒体 `previews.timed`、文档/压缩包 `content.preview`）；模型包规格与解析语义见设计书 §15。

**参数与结果**：

```ts
type ModelPreviewSelector = {
  views?: ("front" | "right" | "back" | "top")[]; // 仅 3D；省略四视图；最多 16 项
  skin?: string;                // 仅 Spine；省略 default 或第一个皮肤
  animation?: string;           // Spine animation 或 Live2D motion group/motion
  expression?: string;          // 仅 Live2D 表情名
  sample_ms?: u64;              // 仅 Spine 且必须同时提供 animation（否则 animation_required），默认 0
  background?: "checkerboard" | "light" | "dark"; // 默认 checkerboard
  width?: u32;                  // cell 宽，16–512，默认 256
  height?: u32;                 // cell 高，16–512，默认 256
  columns?: u32;                // 1–16；3D 默认 min(2, views)，其他默认 min(4, 帧数)
};

type PreviewsModelParams = {
  asset_id: string;
  version_id?: string;
  selector?: ModelPreviewSelector;
  inline?: boolean;             // true 时结果附带 inline InlinePreview
};

type PreviewsModelResult = { preview: PreviewManifest; inline?: InlinePreview };

type ModelPreviewMeta = {
  family: "3d" | "spine" | "live2d";
  renderer: ProcessorRef;       // 实际渲染器（主渲染器或 fallback）
  primary_renderer?: ProcessorRef; // 主家族渲染器（降级/二进制 fallback 时保留）
  fallback?: "texture_thumb";
  selector: ModelPreviewSelector; // 规范化后的选择器（含默认值）
  views?: string[];
  skin?: string;
  animation?: string;
  expression?: string;
  sample_ms?: u64;
  labels?: string[];            // Live2D motion_group/motion/expression 标签等
  warnings?: ContentWarning[];
};

type ModelRenderState = {
  available: boolean;           // 主模型渲染器当前是否可用
  state: "ready" | "partial" | "unsupported" | "failed";
  renderer?: ProcessorRef;      // 主渲染器
  reason?: string;              // renderer_disabled / no_renderable_geometry / unsupported_format / partial_content / render_failed / renderer_unavailable
  fallback?: "shiori-texture-thumb";
};

type ContentModelTextureView = {
  file_role: FileRole;
  ordinal?: u32;
  relative_path?: string;
  present: boolean;
  width?: u32;
  height?: u32;
};

type ContentModelSummary = {
  family: string;
  format_id: string;
  format_version?: string;
  statistics: object;
  dependencies: ContentDependency[];
  materials: string[];
  actions: string[];
  skins: string[];
  expressions: string[];
  motion_groups: string[];
  textures: ContentModelTextureView[];
  readable: boolean;            // 源文件包可读取/导出
  renderable: boolean;          // 主渲染器可用且存在可渲染几何/纹理
  render_state: ModelRenderState;
};

type ContentModelPreview = ContentModelSummary & {
  previews: { preview_id: string; kind: PreviewKind; selector: ModelPreviewSelector; renderer: ProcessorRef; fallback?: "texture_thumb" }[];
};
```

- `PreviewManifest` 兼容扩展：处理器为实际渲染器（`shiori-model-raster`/`shiori-spine-collage`/`shiori-live2d-sheet`/`shiori-texture-thumb` v1），`kind = "frame"`（单帧）或 `"contact_sheet"`（多帧），新增可选 `model: ModelPreviewMeta`；每帧 `frame_key`（3D 视图名、Spine `slot/attachment`、Live2D `texture-<i>` 或 fallback `texture-<i>`）、`label = index+1`、`source_file`/`source_file_ordinal`（3D `primary`；Spine 为对应页面贴图 role/ordinal；Live2D 为贴图 role/ordinal）、`source_rect`、`preview_rect`、`pixel_sha256`（cell 输出 RGBA8 摘要）与确定性指纹。PNG 为含背景与编号的确定性输出。
- **渲染器**：3D `shiori-model-raster@1` 按固定 `front`/`right`/`back`/`top` 正交 z-buffer、平面光照、最近邻 PNG 贴图与整数/定点光栅化；Spine `shiori-spine-collage@1` 按所选皮肤槽位/附件拼贴 atlas 区域（不模拟 IK/约束/网格变形，降级时仅告警不伪造完整运行时）；Live2D `shiori-live2d-sheet@1` 拼贴贴图页，校验 `animation`（动作组或动作）与 `expression` 并把动作/表情标签写入 `model.labels`，不解码 moc3 姿态；`shiori-texture-thumb@1` 为贴图缩略图降级渲染器，始终可用。单次模型预览最多渲染 32 帧（3D 视图最多 16），超出时截断并警告 `model_preview_frames_truncated`。`ModelPreviewSelector` 中不适用于当前家族/格式的字段返回 `invalid_request`（`field = "selector.<field>"`，`reason = "selector_not_supported"`）；未知皮肤/动作/动作组/表情返回 `invalid_request`（`reason = "unknown_selector_value"`），并按解析后的 scene 校验，渲染器禁用或走贴图 fallback 时同样生效；尺寸/列数越界返回 `out_of_range`；`sample_ms` 无 Spine `animation` 返回 `animation_required`。
- **缓存与重建**：缓存键包含 `cache_kind = "model_preview"`、family、实际渲染器与版本、主渲染器、fallback 标记、规范化 selector、背景/布局、`asset_id`/`version_id` 与版本全部 FileRef 的 `role`/`ordinal`/`relative_path`/`blob_sha256`/`mime`/`size_bytes`；`preview_id = pv_<sha>`。PNG 写入 `derived/previews/<preview_id>.png`，清单与 `content_sha256` 写入 `derived_outputs`（`output_kind = "preview"`）。缓存命中时 `previews.read` 直接返回并修复摘要；`previews.model` 与 `content.preview` 在派生暂停（`derived_paused` 或 `index_paused`）时返回 `conflict`/`derived_paused` 且不写派生缓存；`previews.read` 缓存命中时直接返回并修复摘要；缓存缺失时按清单 `model.selector` 与版本不可变文件包确定性重建并校验 `preview_id`（派生暂停返回 `conflict`/`derived_paused`；仅清单本身为主渲染不可用降级时强制贴图 fallback，主渲染清单在主渲染器被禁用时返回 `unsupported_type`/`reason = "renderer_unavailable"` 且不重建缓存），相同版本、选择器与渲染器重复渲染得到相同 PNG 与帧像素摘要。旧版本预览继续按旧版本 FileRef（含旧贴图/旧动作）读取或重建；换版产生新缓存。
- **降级与失败**：`SHIORI_DISABLE_MODEL_RENDERER=1`（或 `true`）禁用主渲染器：导入仍成功，能力 `preview_state` 在有可用贴图时为 `partial`、无可用贴图时为 `unsupported`，`render_state = {available:false, state:"partial"|"unsupported", renderer:主渲染器?, reason:"renderer_disabled", fallback?:"shiori-texture-thumb"}`；fallback 与 `preview_state = partial` 只按成功解析（存在且已解码）的贴图计算（`texture_files[].present` 且具有解码宽高，全部缺失或无效时不声称 fallback）；`previews.model` 与 `content.preview` 在存在可用贴图时返回 `shiori-texture-thumb` 贴图缩略清单（`model.fallback = "texture_thumb"`、`primary_renderer` 为主渲染器），无可用贴图时返回 `unsupported_type`（`reason = "renderer_unavailable"`）；`previews.get` 返回的模型 capability 同样应用动态渲染器状态（禁用后 `preview_state` 为 `partial`/`unsupported` 并附 `model_renderer_disabled` 限制）；源内容 `content.read` 与已缓存预览仍可读取。渲染失败（包括仅测试故障开关 `SHIORI_TEST_MODEL_RENDER_FAIL=1`）不修改权威：`previews.model` 返回 `invalid_request`（`reason = "render_failed"`），`content.preview` 返回摘要与 `render_state = {available:false, state:"failed", reason:"render_failed", fallback?}`、`previews = []`、`preview_state`/能力为 `failed`；`content.preview` 只降级显式 `invalid_request`（`reason = "render_failed"`）或 `unsupported_type`，其他错误（如 blob 读取失败、越界产生的 `internal`）原样传播。独立二进制模型包（`parse_state = unsupported`）`content.preview` 返回 `kind = "model"`、`readable = true`、`renderable = false`、`render_state.state = "unsupported"`、`reason = "unsupported_format"`；无贴图时 `previews.model` 返回 `unsupported_type`（`reason = "unsupported_format"` 或 `renderer_unavailable`），有包内可用贴图时可返回 `texture_thumb` fallback。
- **错误**：`not_found`（隐藏/不存在/版本不属于资产/已清除）、`invalid_request`（空 ID、selector 字段不支持/取值非法/越界、渲染失败、`pixel_limit_exceeded`）、`unsupported_type`（非模型资产、无可用渲染器/格式、`unsupported_format`）、`conflict`（派生暂停且缓存缺失）、`capability_required`、`unauthenticated`。
- **模型内容单元与定位符（§8.60 补充）**：glTF/OBJ 单元种类 `model_node`/`model_mesh`/`model_material`/`model_texture`/`model_skin`/`model_animation`（定位符 `{kind, path, index}`，如 `/nodes/{i}`、`/meshes/{i}`、`/materials/{i}`、`/images/{i}`、`/skins/{i}`、`/animations/{i}`；OBJ 对象/网格用 `/objects/{i}` 与 `/objects/{i}/mesh`、材质 `/materials/{i}`、贴图 `/textures/{i}`）；Spine 单元种类 `spine_bone`/`spine_slot`/`spine_skin`/`spine_attachment`/`spine_animation`（定位符骨架路径 `/bones/{i}`、`/slots/{i}`、`/skins/{i}`、`/skins/{i}/slots/{j}/attachments/{k}`、`/animations/{i}` 并附 `skin_index`/`slot_index`/`attachment_index` 等稳定索引）；Live2D 单元种类 `live2d_texture`/`live2d_motion`/`live2d_expression`（定位符 `/FileReferences/Textures/{i}`、`/FileReferences/Expressions/{i}`、`/FileReferences/Motions/{group_index}/{index}`，含 `group`/`file`/`index` 等稳定字段）。所有模型定位符键按规范化 JSON 排序后存储；驱动 `model_texture` 单元文本包含规范化 `relative_path`（OBJ 同时包含原始引用路径），缺失外部贴图保留声明的规范化相对路径且角色为 `texture`（不伪装为 `primary`）；同名项以 `#<n>`（`n` 从 2 起）消歧并写 `duplicate_name` 警告。模型统计字段使用稳定键（`family`、`vertex_count`、`triangle_count`、`node_count`、`mesh_count`、`material_count`、`texture_count`、`skin_count`、`animation_count`、`bone_count`、`slot_count`、`attachment_count`、`expression_count`、`motion_group_count`、`motion_count`、`bounds`、`material_names`、`action_names`、`skin_names`、`expression_names`、`motion_group_names`、`texture_files` 等）。
- **依赖与限制**：模型依赖闭合拒绝绝对路径/URL/盘符/`..`（`invalid_dependency_path`），并只接受规范化后精确的包内路径或描述文件父目录拼接（禁止 basename 与显示名兜底）；硬依赖缺失为逐项 `missing_dependency`，软依赖缺失为 `partial` 警告（`missing_texture_dependency`/`missing_material_library`/`missing_atlas_region`/`missing_expression_file`/`missing_motion_file`/`missing_optional_dependency` 等）；Spine 父骨任意环返回 `invalid_spine_skeleton`，atlas region 超出页面实际像素尺寸产生 `atlas_region_out_of_bounds` 警告且不映射渲染。文本预算（GLB JSON chunk、OBJ MTL、Spine atlas 等 8 MiB）、参数/结构预算与聚合贴图像素预算（16,777,216 像素 / 64 MiB RGBA，`limit = "model_texture_pixels"`）及聚合纹理源字节预算（64 MiB，`limit = "model_texture_bytes"`）超限返回 `invalid_request`（`reason = "content_limit_exceeded"`、`limit`、`limit_value`），聚合索引值（1,500,000）与几何超限按解析器截断并警告（`model_geometry_truncated`）。不内嵌 Draco/meshopt 解码或专用运行时；moc3 仅校验公共头部（magic `MOC3`、版本字节 1–4、最小 64 字节），不解码负载。

### 8.65 多库跨库转移：`admin.transfer.preflight` / `export` / `import` / `finalize` / `status`

阶段 6.1 在库 schema v22 新增仅 admin 通道可调用的跨库转移 API；设计语义见设计书 §16。`preflight` 与 `status` 为只读；`export`/`import`/`finalize` 为写命令，支持标准信封幂等键、审计与结构化错误。所有方法只写本库权威状态；源资产内容/元数据/生命周期在 export 阶段保持不变，import 不读取源库，finalize 只把源资产移入回收站。错误码沿用 §5.2；稳定 `details.reason` 在下文列出。

**通用校验与错误**：

- `transfer_id`：1–128 字符 `A-Za-z0-9._:-`，否则 `invalid_request`/`invalid_transfer_id`；`asset_id`、`target_library_id`、`source_library_id` 为非空标识（≤256 字符且无控制字符），否则 `invalid_request`/`invalid_value`。源库与目标库相同返回 `conflict`/`same_library`。
- `package_dir`（export/import）：非空绝对路径且 ≤2048 字符；逐段拒绝 `.`/`..`、NUL、不可移植路径段（含父链各段）与 `.shiori-` 保留前缀，拒绝根目录；父目录必须是真实目录且祖先链无符号链接；目标与库目录/运行时目录不得相等或任一方包含另一方（`invalid_request`/`not_absolute`/`invalid_package_dir`/`parent_not_found`/`parent_not_directory`/`path_not_allowed`/`symlink_not_allowed`/`not_directory`）；export 允许目标不存在（父目录须存在），import 要求目标存在且为真实目录（`package_not_found`）。
- 未知参数键返回 `invalid_request`/`unknown_field`；`placement_override`/`target_placement` 仅接受 `{"path": "..."}` 且路径须符合 §7.1。

#### `admin.transfer.preflight`

参数：`{asset_id, target_library_id?, target_placement?}`（只读）。当提供 `target_library_id` 时为源库视角，否则为目标库导入视角。结果 `TransferPreflightResult`：

```ts
type TransferBlocker = { code: string; message: string; details?: object };
type TransferAssetInfo = {
  asset_id: string;
  asset_class: AssetClass;
  lifecycle: "active" | "trashed" | "purged";
  current_version_id?: string;
  metadata_revision: u64;
  placement: Placement;
  file_count: u64;        // 当前版本 FileRef 数
  total_size_bytes: u64;  // 当前版本 FileRef 大小之和
  created_at: string;
  updated_at: string;
};
type TransferPlacementCheck = { path: string; available: bool; current_asset_id?: string };
type TransferReceiptView = {
  transfer_id: string;
  direction: "export" | "import";
  peer_library_id: string;
  asset_id: string;
  source_version_id?: string;
  metadata_revision?: u64;
  package_digest?: string;
  state: "exported" | "imported" | "finalized";
  detail: object;
  created_at: string;
  updated_at: string;
};
type TransferPreflightResult = {
  library_id: string;
  asset_id: string;
  target_library_id?: string;
  asset_exists: bool;
  asset?: TransferAssetInfo;
  can_export: bool;
  can_import: bool;
  transferable: bool;     // 与 can_export 相同
  blockers: TransferBlocker[];
  placement: TransferPlacementCheck;
  existing_export_receipt?: TransferReceiptView;
  existing_import_receipt?: TransferReceiptView;
};
```

- 本地资产存在、生命周期 `active` 且当前版本存在时 `can_export = true`，否则 blockers 包含 `asset_not_found`/`asset_not_active`/`asset_missing_current_version`。目标视角中 `!asset_exists` 且有效目标位置未被其他活跃资产占用时 `can_import = true`，blockers 包含 `asset_id_exists`/`placement_conflict`（`details.current_asset_id`）。有效目标位置为 `target_placement.path`，未提供时为本地资产当前位置（不存在时为 `/`）；非 root 位置查询占用时排除本地资产自身。`existing_*_receipt` 返回该资产最近一条对应方向回执。只读不写。

#### `admin.transfer.export`

参数：`{transfer_id, asset_id, target_library_id, package_dir}`。校验目标库与本地库不同；源资产存在且 `active`、当前版本存在（否则 `not_found`/`asset_not_found` 或 `conflict`/`asset_not_active`/`asset_missing_current_version`）。结果 `TransferExportResult { transfer_id, asset_id, source_library_id, target_library_id, package_dir, package_digest, source_version_id, metadata_revision, version_ids, file_count, total_size_bytes, state, already_exported }`。

- **包格式（schema_version = 1）**：目录包含 `transfer.json` 与 `blobs/<sha256>`。`transfer.json` 为 JSON 对象：

```ts
type TransferManifest = {
  schema_version: 1;
  transfer_id: string;
  source_library_id: string;
  target_library_id: string;
  asset_id: string;
  asset_class: AssetClass;
  exported_at: string;
  source_version_id: string;
  metadata_revision: u64;
  package_digest: string;
  asset: {
    placement: Placement;
    lifecycle: "active";
    created_at: string;
    updated_at: string;
    created_by: ActorRef;
    metadata: {
      revision: u64;
      fields: MetadataFields;
      field_sources: Record<string, FieldSource>;
      history: MetadataRevisionEntry[];
    };
    derivation?: AssetDerivationView;
    relations: RelationRef[];
    collections: {
      collection_id: string; name: string; description?: string; revision: u64;
      created_at: string; updated_at: string; created_by: ActorRef;
      added_at: string; added_by: ActorRef;
    }[];
    rights: {
      revision: u64; updated_at: string; updated_by: ActorRef;
      fields: Record<RightsField, {known: bool; value?: string}>;
      valid_from_epoch?: i64; valid_until_epoch?: i64;
      history: { revision: u64; at: string; source: RightsSource; changes: RightsFieldChange[]; batch_id?: string }[];
    };
  };
  versions: {
    version_id: string; version_number: u32; origin: VersionOrigin;
    created_at: string; created_by: ActorRef;
    technical_facts: TechnicalFacts; frame_map: FrameMapView;
    sequences: SequenceView[]; default_sequence?: string;
    summary: FrameStructureSummary;
    file_refs: {
      role: FileRole; ordinal: u32; position: u32; name: string; mime: string;
      blob_sha256: string; size_bytes: u64;
      technical_facts?: TechnicalFacts; relative_path?: string;
    }[];
  }[];
};
```

  `package_digest = sha256(canonical_json(manifest 去掉 package_digest 字段) || "\nblobs\n" || 按 sha256 升序的每个唯一 Blob "sha:size\n")`。包内 `blobs/<sha256>` 保存所有版本 FileRef 引用 Blob 的原始字节；不包含派生缓存、分析/OCR/向量、预览、上传草稿、会话或秘密。`file_refs[].position` 保留版本文件位置。`versions` 按 `version_number` 升序；`source_version_id` 为当前版本；`metadata_revision` 与 `asset.metadata.revision` 一致且历史修订非空、递增并到达该修订。包内版本结构校验 FrameMap 帧键唯一、FileRef `(role,ordinal)` 唯一、帧源引用闭合、Sequence 帧键/默认序列存在、相对路径安全及至少一个 `primary` 文件。
- **发布与校验**：读取权威行在短锁内完成；源 Blob 在锁外逐个校验大小与 SHA-256；在 `package_dir` 同父目录创建 `.shiori-transfer-<uuid>.tmp` 暂存目录写入并 fsync Blob 与 `transfer.json` 后原子改名为目标，失败清理暂存；不覆盖既有目录。`package_dir` 已存在时仅接受完全校验通过且 `transfer_id`/`asset_id`/两端库匹配的完整同包用于幂等；预存包损坏、缺 `transfer.json` 或校验失败统一返回 `conflict`/`package_dir_conflict`（`details.existing_reason`/`details.existing_message`）；预存同包须与当前源契约完整一致（比较清单排除 `exported_at`/`package_digest`，覆盖位置、权利修订/字段/历史、元数据修订/字段/历史/来源、版本与 FileRef、关系、集合、类别、`updated_at` 等，并核对 Blob 大小表），任何差异返回 `conflict`/`source_changed`（`details.changes` 列出差异路径，另附期望/当前版本与修订）。本次调用在发布后因幂等异参冲突、并发失败或未提交回执而失败时，必须清理本次创建的包目录并保留既有合法包。
- **回执、幂等与事件**：成功写 export 回执（`direction = "export"`、`peer_library_id = target_library_id`、`source_version_id`、`metadata_revision`、`package_digest`、`state = "exported"`、detail 含 `package_dir`/`exported_at`/`version_ids`/`file_count`/`total_size_bytes`）、审计 `admin.transfer.export`（detail 含 transfer_id/asset/两端库/包路径/摘要/版本/计数）与事件 `transfer.exported {transfer_id, asset_id, source_library_id, target_library_id, package_digest, source_version_id, metadata_revision}`。同 transfer_id 同参重放返回已有结果（`already_exported = true`，状态为 current receipt state）；同 transfer_id 异目标/资产/包路径返回 `conflict`/`transfer_id_conflict` 或 `transfer_params_conflict`；不改变源资产内容、元数据修订、位置或生命周期。若 export 回执已存在但包目录缺失且源仍与回执一致，重放会按回执重建包（保留回执中的 `exported_at` 与 `package_digest`，使规范化摘要一致）；包被篡改/损坏返回 `conflict`/`package_corrupt`。

#### `admin.transfer.import`

参数：`{transfer_id, source_library_id, package_dir, placement_override?}`。结果 `TransferImportResult { transfer_id, asset_id, source_library_id, target_library_id, version_ids, current_version_id, placement, imported, already_imported, package_digest }`。

- 校验 `package_dir` 并完整读取 `transfer.json`：schema 必须为 1；`transfer_id`/`source_library_id` 与请求一致（`conflict`/`package_mismatch`）；`target_library_id` 必须等于本库（`out_of_scope`/`target_library_mismatch`）；清单结构/元数据历史/版本/帧结构/集合/权利校验通过（`invalid_request`/`manifest_invalid`）；`package_digest` 按上述公式复算必须一致（`invalid_request`/`package_digest_mismatch`）；`blobs` 目录必须为真实目录，条目集合与所有版本 FileRef 唯一 Blob 集合完全一致且每个文件为普通文件、大小与 SHA-256 匹配（`invalid_request`/`blobs_missing`/`blobs_invalid`/`blobs_mismatch`/`blob_missing`/`blob_not_regular_file`/`blob_size_mismatch`/`blob_digest_mismatch`）。失败不创建资产，不遗留暂存包可发布半成品。
- 已有 import 回执且 `peer_library_id = source_library_id`、`package_digest` 一致时幂等返回（`imported = false, already_imported = true`，保留原 placement）；同 transfer_id 异来源/摘要返回 `conflict`/`transfer_id_conflict` 或 `package_digest_mismatch`；同 transfer_id 不同 `placement_override` 重放返回 `conflict`/`transfer_params_conflict`。
- 目标库已存在同 `asset_id`（任何生命周期）且无匹配 import 回执返回 `conflict`/`asset_id_exists`（`details.asset_id`）；包内任一 `version_id` 已属于目标库其他资产/转移时返回 `conflict`/`version_id_conflict`（`details.version_id`、`details.existing_asset_id`、`details.asset_id`）。有效位置为 `placement_override` 或包内 `asset.placement`；非 root 位置被其他活跃资产占用返回 `conflict`/`placement_conflict`（`details.current_asset_id`、`placement`）；可用显式 `placement_override` 指定目标库空闲位置。失败不修改已有目标资产或源库。
- Blob 先经内容寻址暂存、校验后放入目标 `blobs/`（已存在同哈希同大小字节复用；失败遗留孤立 Blob 由 GC 清理），再在单个事务内写入：资产（保留源 `asset_id`、类别、`active` 生命周期、目标位置、`current_version_id = source_version_id`、创建/更新时间、创建者、描述元数据字段与 `metadata_revision`）、全部版本（保留 `version_id`/`version_number`/`origin`/`created_at`/`created_by`/`technical_facts`/`frame_map`/`sequences`/`default_sequence`/`summary`）、`version_file_refs` 全字段与原始 `position`（含非连续位置，不重编号；再导出保持原 position）、`blobs` 行、`metadata_field_sources`、`metadata_history`、`asset_relations`（内部/外部目标 ID 原样保留，关系来源优先包内 `relations` 字段来源否则写入转移导入来源）、`asset_derivations`（保留来源资产/版本/选择/处理器/参数/创建时间；目标不存在的来源交付引用清空）、`asset_rights` 与 `asset_rights_history`（保留修订、七字段已知/未知与取值、时间有效期、来源、变更、批次）、按名称查找或创建 `collections`（保留名称/描述，存在则复用，不存在新建）并加成员与集合审计（成员变化推进集合修订；资产视图的 `collections` 为当前目标集合 ID；历史修订中的旧集合 ID 作为审计值保留）、`metadata_field_sources` 的 `collections` 来源在缺失时补写转移导入来源；写 `asset.created`（`origin = "transfer_import"`、`transfer_id`）与 `transfer.imported` 事件、`admin.transfer.import` 审计（含 transfer_id/资产/两端库/包摘要/版本/位置/集合映射）、import 回执（`state = "imported"`，detail 含 `package_dir`/`version_ids`/`current_version_id`/`placement`/`placement_overridden`/`collections`/`imported_at`），并 bump `index_generation`、置 `search_documents_reconcile = true`、写入版本统计/预览 outbox。提交后在锁外尽力重建检索文档（失败只记日志，不回滚权威导入）；内容 profile/units 与预览按需懒重建，因此导入后 `assets.get`/`assets.search`/`content.inspect`/`previews.*`/`assets.export` 可用。
- 不修改源库资产或回执；Blob 内容寻址复用，相同哈希不重复写入字节。

#### `admin.transfer.finalize`

参数：`{transfer_id, target_library_id, package_digest}`（`package_digest` 为 64 位小写十六进制，否则 `invalid_request`/`invalid_value`）。结果 `TransferFinalizeResult { transfer_id, asset_id, target_library_id, lifecycle, finalized, already_finalized }`。

- 找不到 export 回执返回 `not_found`/`transfer_not_found`；回执目标库或摘要不匹配返回 `conflict`/`target_library_mismatch` 或 `package_digest_mismatch`；已 `finalized` 的回执幂等返回（`finalized = true, already_finalized = true`，lifecycle 取自回执 detail）。
- 源导出回执为 `exported` 时：加载源资产；不存在或已 `purged` 返回 `not_found`/`asset_not_found`；已被其他操作 `trashed` 返回 `conflict`/`asset_not_active`；当前版本或 `metadata_revision` 与导出时不同返回 `conflict`/`source_changed`（`details.expected`/`details.current` 提供期望与当前值），源资产保持原状。核对通过后在单事务内将源资产置为 `trashed`（写 `trashed_at`/`trashed_at_epoch` 与按当前保留策略计算的 `purge_after`/`purge_after_epoch`，`updated_at` 更新），保留全部版本、元数据、关系、集合并可经 `assets.restore` 恢复；更新 export 回执 `state = "finalized"` 并在 detail 记录 `finalized_at`/`lifecycle`/`auto_trashed`；写 `asset.trashed` 事件（含 `transfer_id`）、`derived.lifecycle_stats` outbox、审计 `admin.transfer.finalize`（detail 含 action `transfer.finalized`、transfer_id、目标库、摘要、生命周期、保留期、版本/修订），bump `index_generation`。不物理清除源 Blob。

#### `admin.transfer.status`

参数：`{transfer_id}`（`transfer_id` 按上述字符规则校验）。只读返回本库该 transfer 的 export/import 回执（按方向）：`TransferStatusResult { transfer_id, receipts: TransferReceiptView[], export?: TransferReceiptView, import?: TransferReceiptView }`；无回执时列表为空、`export`/`import` 省略。`detail` 解析为 JSON 对象。

**协调器与 CLI（非 Core API 真源摘要）**：独立 crate `crates/shiori-hub` 通过上述 admin 方法与 data 通道 `session.open`/`assets.search`/`assets.get`/`previews.*`/`content.*` 工作，不直接打开库数据库或 Blob；状态目录由 `--hub-dir`/`SHIORI_HUB_DIR` 指定，原子 JSON 保存库注册表（别名/库 ID/目录/运行时/权重）、传输进度与协调审计（跨进程文件锁串行化读改写、临时文件 fsync 后原子替换并保留上一版本备份，主文件损坏或缺失时加载恢复备份），主体默认 AI `shiori-hub`（可用环境变量 `SHIORI_HUB_PRINCIPAL_KIND`/`SHIORI_HUB_PRINCIPAL_ID` 或搜索覆盖）。打开/复用 data 会话时核对 `session.scope.library_id` 与注册库 ID（不一致返回 `library_mismatch`，不执行搜索/路由/转移）。跨库检索采用按库排名 RRF `weight / (60 + rank)`、内容指纹去重（FileRef 角色/序号/哈希/大小，忽略文件名；帧级结果还将 `frame_key` 纳入分组与 tie-break）、`duplicate_sources`/`shared_version_id`、绑定查询/过滤/limit/库集合/主体/preview/result_level/各库 `index_generation` 的游标（变化 `conflict`/`index_generation_changed`、库掉线 `conflict`/`library_offline`）、`coverage` 离线覆盖与全部离线空结果；支持可选 `preview`（`contact_sheet`/`filmstrip`）与 `result_level`（`asset`/`frame`）透传到各库 `assets.search`，命中卡片携带 `preview_ref`；路由读取使用原库 data 会话并把 `library_id`/`library_alias`/`library_name` 合并到原结果对象。协调器 `plan` 预检 hub 包路径（绝对、逐段可移植、祖先无符号链接、不与源/目标库或运行时重叠、目标不存在）并在不满足时标记 `package_dir_invalid`/`package_dir_conflict` 阻塞项；`commit`/`resume` 在执行 export/finalize 前按协调器主体以 data 会话复核源资产可读且活跃（隐藏/越权不执行）；`resume` 仅恢复已进入 commit 的计划（纯 `planned` 跳过、`blocked` 返回 `plan_blocked`），finalize 前必须两端在线且核对 source export 与 target import 回执（`transfer_id`/`peer_library_id`/`asset_id`/`package_digest`、状态匹配）；目标离线、缺回执或不匹配（`target_receipt_missing`/`receipt_mismatch`）以及 source 已 finalized 但 target 回执未验证时保持可恢复/待人工状态且不标记 `completed`。`plan`/`commit`/`resume`/`status`/`list` 与 CLI `shiori hub library|search|asset|preview|content|transfer` 的具体字段以 `crates/shiori-hub` 公开类型与 CLI 输出为准；CLI 支持全局 `--hub-dir`、`--json`，错误以稳定文字退出码非零返回。MCP 工具面保持 21/13/15/21，不新增多库工具。

### 8.66 租户归属：`admin.tenant.get` / `admin.tenant.set` / `admin.tenant.ensure` / `admin.tenant.stats`

- 通道：仅 admin；`admin.tenant.get`/`admin.tenant.stats` 只读（不写审计/事件），`admin.tenant.set` 支持幂等键并写审计/事件。库 schema 保持 v22：租户归属保存于既有 `settings` 表的 `tenant_id` 键（未设置时键不存在/读取为无），不新增表或迁移；备份（SQLite 一致性快照）与恢复保留 `settings`，因此保留租户归属与既有审计/事件历史，恢复后的新审计/事件序列继续递增。
- `admin.tenant.get`：参数 `{}`，结果 `TenantGetResult { tenant_id?: string }`（未设置时省略该字段）。
- `admin.tenant.set`：参数 `TenantSetParams { tenant_id: string }`；`tenant_id` 必须匹配 `[A-Za-z0-9._-]{1,64}`，否则 `invalid_request`（`field = "tenant_id"`、`reason = "invalid_tenant_id"`）；未知字段 `unknown_field`，缺失字段 `missing_field`。结果 `TenantSetResult { tenant_id: string, changed: bool }`。写入成功且值变化时在同一事务内更新设置、写审计 `admin.tenant.set`（资源 `tenant:<tenant_id>`，detail 含 `tenant_id`/`previous`/`changed: true`）与事件 `tenant.changed { tenant_id, previous }`；与当前值相同时幂等成功（`changed = false`）且不重复写审计或事件。提供幂等键时按通用规则缓存结果（同键异参返回 `conflict`/`idempotency_key_reused_with_different_params`；重放返回首次结果且不重复审计/事件）。失败请求按通用 admin 通道规则写失败审计。
- `admin.tenant.ensure`：参数 `TenantEnsureParams { tenant_id: string }`（校验同 `set`）；供 Hub 注册时原子绑定归属，支持幂等键与通用幂等规则。事务内若库尚未设置租户，则写入设置、审计 `admin.tenant.ensure`（资源 `tenant:<tenant_id>`）与事件 `tenant.changed { tenant_id, previous: null }`，返回 `TenantEnsureResult { tenant_id, changed: true }`；若已设置为相同租户则幂等成功（`changed = false`，不重复写审计/事件）；若已绑定不同租户则返回 `conflict`（`details.reason = "tenant_mismatch"`、`existing`、`requested`）。并发调用只有一个租户成功，其余返回 `tenant_mismatch`，不会覆盖已有归属。
- `admin.tenant.stats`：参数 `{}`，结果 `TenantStatsResult { library_id, tenant_id?, library_path, runtime_dir, assets, jobs, audit_events, events }`，供 Hub 预检与诊断；只读，不修改状态。
- `admin.server.info` 增加可选 `tenant_id?`（仅管理员可见）；数据会话仍绑定库（`session.scope.library_id`），不因租户字段改变会话范围或权限。跨租户隔离由每租户专属库/Core/运行时/备份与 Hub 路由保证，禁止共享库目录/Blob/Core。

### 8.67 协调器租户、远程传输与主机接管（Hub/CLI 摘要）

- 本节描述 `crates/shiori-hub` 与 `shiori` CLI 对 Core API 的协调约定（不新增 Core 方法；库 schema 保持 v22）。
- **Hub 租户状态**：`hub.json` 的库记录增加 `tenant_id`（旧状态缺省补 `"default"`）、传输记录增加 `tenant_id`、审计条目增加可选 `tenant_id`，并增加 `tenant_quotas: {tenant_id: {max_libraries?, max_transfer_bytes?}}`；旧状态文件兼容加载（库记录的 `admin_token_env`/`admin_token_file` 字段序列化名与 CLI 一致，同时兼容旧状态中的 `admin_auth_env`/`admin_auth_file` 别名，只保存来源名称或绝对路径，不保存令牌值）。CLI 全局 `--tenant ID` 指定当前租户（默认 `default`），`shiori hub tenant list|get|set-quota` 查询/设置配额（`max_libraries > 0`，`max_transfer_bytes >= 0`；`list --all` 仅返回 Hub 管理元数据）。
- **范围与配额**：全部 Hub 命令（`library add/list/remove/probe/failover`、`search`、`asset/preview/content` 路由、`transfer plan/commit/resume/status/list`）按当前租户过滤/校验；跨租户显式引用返回 `out_of_scope` 或 `not_found`；跨租户 transfer 计划拒绝。注册冲突全局检查：同一 `library_id`、`runtime_dir`、`library_dir`、`data_address` 或 `admin_address` 不能在不同租户或不同别名下重复注册，`library add` 在状态锁内二次复核后拒绝（同租户别名/库 ID 冲突返回 `conflict` 的 `alias_exists`/`library_id_exists`，跨租户同库标识返回 `tenant_mismatch`，路径/端点冲突返回 `conflict` 的 `runtime_dir_exists`/`library_dir_exists`/`data_address_exists`/`admin_address_exists`）。`max_libraries` 在 `library add` 状态写入锁内复核，超限返回 `quota_exceeded`（`quota = "max_libraries"`）；`max_transfer_bytes` 在 transfer `plan` 入队、`commit`/`resume` 及每个执行步骤的状态修改锁内复检，超限返回 `quota_exceeded`（`quota = "max_transfer_bytes"`）；传输记录缺少 `total_size_bytes` 时按来源资产当前版本重新计算，无法计算则拒绝（`conflict`/`missing_total_size_bytes`），不得按 0 处理。
- **远程传输与令牌**：库注册可带 `data_address?`/`admin_address?`（`IP:PORT` 字面量）与 `admin_token_env?`/`admin_token_file?`（互斥）；`admin_token_file` 在注册时规范化为绝对路径后保存，后续命令不依赖调用方当前工作目录。地址规则：接受字面量环回 IPv4 `127.0.0.0/8` 与 IPv6 `::1`；拒绝主机名（`invalid_request`/`invalid_address`）、IPv4 映射 IPv6 地址（`mapped_address_not_allowed`）与非环回地址（除非 `SHIORI_ALLOW_REMOTE_HUB_CONNECT=1`，否则 `remote_address_not_allowed`）。未提供地址时按运行时目录的 `data.tcp`/`admin.tcp` 描述符发现，无描述符回退本地端点；未提供令牌来源时读取运行时 `admin.token`。Hub 状态/审计/JSON 输出只记录地址与令牌来源名称或路径，不记录令牌值，错误与日志同样不包含令牌；连接失败/超时映射为 `library_offline`/`admin_token_unavailable` 等稳定错误并附带 `connect_outcome`（`connection_refused`/`endpoint_missing`/`timeout`/`unreachable`/`io_error`/`probe_failed`/`api_error`），不阻塞其他库。每次 Hub 使用库（probe、admin 调用、data 会话、搜索、路由、转移）前都通过 `admin.server.info` 复核 `library_id`、路径与 `tenant_id`（缺省视为 `default`），与注册记录不一致返回 `tenant_mismatch` 或 `library_mismatch` 且不读写/搜索/转移；TCP data 通道按 §3 禁止 `session.open`，Hub 通过 admin 通道 `admin.session.issue`（`read_only`、`shiori-hub` 适配器、默认有限 TTL）签发委托会话后连接 data TCP。`library add` 先经 `admin.server.info` 校验，再以 `admin.tenant.ensure` 原子绑定当前租户（不同租户返回 `tenant_mismatch`），并打开所选 data 通道调用 `server.info`/`session.info` 比对 admin 实例的 `library_id`/`started_at`/`pid` 与会话范围/主体，不一致返回 `library_mismatch` 且不写入注册。
- **`library failover`**：CLI `shiori hub library failover --alias A --library NEWDIR --runtime-dir NEWRT [--data-address ...] [--admin-address ...] [--admin-token-env/file ...] [--timeout-seconds N] [--name ...] [--weight ...]`。写权释放必须可验证：若旧库本地 `library_dir` 可见，必须实际打开 `<library>/core.lock` 做非阻塞独占加锁/解锁证明其未被持有；目录缺失、锁文件缺失、无法取得/探测锁或端点无法明确确认停止均返回稳定 `write_ownership_unverified` 并拒绝 failover（不提供绕过确认开关，注册不变）。旧 Core 在线时先校验其注册身份/租户，再请求 `admin.shutdown`，等待端点明确拒绝连接（`connect_outcome = "connection_refused"` 或本地 `endpoint_missing`，**不接受超时/不可达/探测失败**）且本地锁可独占取得；旧端点初始不可达/超时或库目录不可见（无论是否取得 shutdown 确认）均拒绝 `write_ownership_unverified` 且不请求关闭或修改注册；旧端点已关闭但锁仍被持有超时返回 `conflict`（`old_core_still_online`）。随后经所选传输验证新 Core：`admin.server.info` 的 `library_id` 等于旧注册（否则 `library_mismatch`）、租户等于注册租户（缺省视为 `default`，否则 `tenant_mismatch`）、schema 在支持范围内（`1..=22`，否则 `schema_unsupported`）、库/运行时路径匹配，并打开 data 会话验证实例身份（`library_id`/`started_at`/`pid`）、会话范围与主体（不一致返回 `library_mismatch`）。成功后原子更新注册的 `library_dir`/`runtime_dir`/地址/令牌来源/`name`/`weight`（保留 `alias`/`tenant_id`/`library_id`/`added_at`），写 Hub 审计 `library.failover`（含 `alias`/`library_id`/`tenant_id`/`old`/`new`/`old_online`/`shutdown_requested`/RFC3339 `at`）；任一步失败均不改注册。`shiori core restart`/`core upgrade` 保留原监听地址，并在原监听为非环回时显式向后继 Core 传递 `SHIORI_ALLOW_REMOTE_BIND=1`。阶段 6.2A 不提供独立只读检索服务（6.2B）或实时协作（6.3）。

### 8.68 独立只读检索服务：`admin.search_service.*` 与服务协议

仅 admin；库 schema 保持 v22 无迁移：配置保存于 `settings.search_service` JSON `{enabled, endpoint?}`（默认不存在/关闭）；快照位于 `<library>/derived/search_service/snapshot.json`（派生可重建，私有目录 0700、文件 0600，临时文件+fsync+原子重命名，不进入备份/恢复清空派生目录；备份保留设置、恢复后快照缺失由查询或同步按需重建）。`shiori-search` 随发布归档与 Arch 包一同分发。

- **`admin.search_service.get`**：只读，不写审计/事件；参数 `{}`；结果 `SearchServiceStatus { enabled, endpoint?, snapshot_path, snapshot_exists, snapshot_valid, snapshot_library_id?, snapshot_index_generation?, snapshot_generated_at?, snapshot_sha256?, snapshot_document_count, current_index_generation, snapshot_in_sync }`。`snapshot_exists` 表示文件存在；`snapshot_valid` 表示可解析且通过 schema/唯一性校验；`snapshot_in_sync` 要求快照 `library_id` 与当前库一致且 `snapshot_index_generation == current_index_generation`。配置文件缺失/损坏时按关闭读取。
- **`admin.search_service.set`**：支持幂等键并写审计/事件；参数 `SearchServiceSetParams { enabled: bool, endpoint?: string }`，未知字段 `unknown_field`。`endpoint` 必须是可解析的 `IP:PORT` 字面量、端口非 0、无空白/控制字符且默认为字面量环回地址（`127.0.0.0/8`/`::1`）；否则 `invalid_request`（`field = "endpoint"`，`reason = "invalid_endpoint"`/`"non_loopback_endpoint"`/`"endpoint_required"`）。`enabled = true` 时 `endpoint` 必填；非环回只有在显式设置 `SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1` 时允许（与 Core 非环回监听一致的显式开关，仍须置于 TLS 代理/SSH 隧道等受保护传输之后）。该开关在每次查询与 `admin.search_service.sync` 时按当前进程环境重新复核：关闭开关、改配非环回或从备份恢复后遗留的非环回 endpoint 会被拒绝（查询返回 `fallback` 且 `reason = "endpoint_not_allowed"`；同步返回 `invalid_request`/`non_loopback_endpoint`），不会发出连接。结果 `SearchServiceSetResult { enabled, endpoint?, changed }`；值变化时同事务更新设置、写审计 `admin.search_service.set`（资源 `search_service:config`，detail 含新/旧 `enabled`/`endpoint` 与 `changed: true`）与事件 `search_service.changed { enabled, endpoint, previous: { enabled, endpoint }, changed }`；与当前配置相同则 `changed = false` 且不重复审计/事件。幂等重放返回首次结果；同键异参 `conflict`/`idempotency_key_reused_with_different_params`。
- **`admin.search_service.sync`**：支持幂等键并写审计；参数 `{}`。复用当前配置校验（启用时 endpoint 必须存在且通过非环回开关复核）；从当前权威/派生搜索文档重建快照（与 `assets.search` 加载文档同一模型：当前活跃当前版本，缺失/陈旧派生文档按权威元数据与当前语义/OCR/内容派生回退），在数据库锁外按临时文件+fsync+原子重命名写入私有目录，并返回 `SearchServiceSyncResult { library_id, index_generation, document_count, snapshot_sha256, generated_at, snapshot_path }`。`index_generation` 为快照捕获时的当前库代次；文件写入失败返回 `internal` 且不提交审计。写审计 `admin.search_service.sync`（资源 `search_service:snapshot`，detail 与返回字段一致）；幂等重放返回首次结果。同步不修改权威状态、不递增索引代次；`derived_paused` 时仍可显式同步。写盘前检查文档数（≤1,000,000）与序列化字节数（≤256 MiB）；超限返回 `invalid_request` 且 `details.reason = "snapshot_documents_exceeded"`/`"snapshot_bytes_exceeded"`、`limit` 与实际值，不写超大文件。写入成功后 Core 缓存该快照的指纹、SHA-256、库标识与索引代次；文件未变时不重复读取/哈希，代次、文件或库身份变化及备份恢复清空派生后缓存失效。
- **快照格式（schema v2）**：文件为 UTF-8 JSON 对象：

```ts
{
  schema_version: 2;
  library_id: string;
  index_generation: u64;
  generated_at: string;              // RFC 3339 UTC
  documents: [{
    asset_id: string;
    version_id: string;              // 当前版本
    filename: string; title: string; summary: string; description: string;
    tags: string[]; aliases: string[];
    semantic_summary: string; semantic_description: string;
    semantic_tags: string[]; semantic_scenes: string[];
    ocr: string[];                   // OCR 区域文本条目
    content: string[];               // 内容单元文本条目（不含 ocr_frame）
    ocr_content?: string[];          // 来自 ocr_frame 的内容单元文本（缺省空）
  }];
}
```

  快照按可寻址字段分段保存派生检索文本，不含权限、会话、令牌、Blob、缩略图或原始对象；`(asset_id, version_id)` 必须唯一，`schema_version` 必须为 2，标识非空且长度受限；文件大小上限 256 MiB/文档上限 1,000,000（写入前与读取上限）。隐藏资产可仍在快照中，但只有 Core 当次请求的 `candidate_ids` 可见、按字段掩码评分且 Core 复核后才可能成为结果。
- **服务二进制与协议**：`shiori-search --snapshot <path> --listen <ip:port> [--ready-file <file>] [--shutdown-on-stdin-eof]` 运行独立只读进程，只读取指定快照路径，不打开 `catalog.db`/`library.json`/Blob/其他派生文件，不接受请求中的路径，不执行 shell/SQL/外部网络访问，不在日志记录查询内容。`--listen` 只接受字面量环回地址（非环回/主机名拒绝并退出非 0）；端口 `0` 时把实际地址以单行 `IP:PORT\n` 原子写入 `--ready-file`（私有 0600），优雅关闭时删除 ready-file。优雅关闭在 Unix 由 `SIGINT`/`SIGTERM` 触发，跨平台（含 Windows）可由 `--shutdown-on-stdin-eof` 监听标准输入 EOF 触发。启动前验证快照可读/合法；之后按文件元数据指纹（加载前后比对，若加载期间被替换则闭环重试）缓存解析/归一化索引并在锁外重载交换，不把旧内容绑定到新指纹。TCP 单请求单响应单行 NDJSON（连接关闭即可）；服务端每请求总 deadline 与单连接读/写超时均为 2 秒（超时返回 `timeout` 并断开、释放连接槽位；请求超限返回 `request_too_large`，两者不得混淆），并发连接上限 32、请求行上限 4 MiB、响应上限 4 MiB；`limit` 1–200、`terms` ≤64 且每项 ≤256 字符、`query_units` ≤64、`candidate_ids` ≤100,000 且标识 ≤128 字符。请求/成功响应/错误响应：

```ts
// request
{ library_id: string; index_generation: u64; terms: string[];
  query_units?: [{ term: string; factor: i64 }];
  literal_filename?: string;
  candidate_ids: [{ asset_id: string; version_id: string;
                    fields_mask?: u32 /* 缺省全字段掩码 */ }];
  limit: u32 }
// success
{ ok: true; library_id: string; index_generation: u64;
  results: [{ asset_id: string; version_id: string; score: i64; matched_terms: string[] }];
  total_matched: u64; truncated: boolean }
// error
{ ok: false; error: { code: string; message: string } }
```

  - `fields_mask` 位（Core 按当前 AccessScope/字段/OCR/语义/权利规则为每个候选计算）：`filename`、`title`、`summary`、`description`、`tags`、`aliases`、`semantic_summary`、`semantic_description`、`semantic_tags`、`semantic_scenes`、`ocr`、`content`、`ocr_content`；未设置位或未提供时按旧行为全字段（单独直连兼容）。隐藏字段不得参与评分。
  - 服务校验请求结构/限额与快照 `library_id`/`index_generation` 一致：缺失/损坏快照返回 `snapshot_unavailable`，标识/代次不匹配或文件已更新但请求代次不一致返回 `snapshot_stale`，畸形/非法请求 `invalid_request`，超限请求 `request_too_large`，响应超限 `response_too_large`，并发超限 `server_busy`，超时 `timeout`；错误消息不含查询内容/路径/令牌。仅在快照文档存在且 `(asset_id, version_id)` 与 `candidate_ids` 精确匹配时评分；不返回范围外或版本不符资产。
  - 评分：`query_units`（或兼容旧请求的 `terms`，因子 100）按 Core 同样的归一化（小写、`_`/`-`/空白折叠为单空格）去重；匹配文档 `title`(权重 10)、`tags+aliases`(8)、`filename`(6)、`summary`(4)、`semantic_tags`(5)、`description`(2)、`semantic_summary`(3)、`semantic_description`(2)、`semantic_scenes`(3)、`ocr` 每项(7)、`content` 每项(3) 与 `ocr_content` 每项(3) 的子串命中；每项贡献 `weight*factor + min(4, 命中次数)*weight*10`，其中 `factor` 对应 Core 词项/短语/受控词表别名权重（100/120/90/80）。`matched_terms` 为命中的归一化词项（按请求顺序去重，最多 16 项，每项 ≤256 字符）。若提供 `literal_filename`，结果先按 Core 的字面文件名规则排序（完全相等优先、其次大小写不敏感、其余），再按 `score` 降序、`asset_id` 升序、`version_id` 升序；`total_matched` 为不同匹配候选总数，`truncated = total_matched > limit`，`results` 截断至 `limit`。
- **检索整合、复核与降级**：服务关闭/未配置时 `assets.search` 完全走现有进程内路径；启用且查询解析出词法查询单元时，Core 完成访问范围、生命周期、过滤与可见候选 `(asset_id, version_id)` 收集后再调用，请求携带与进程内一致的去重词法单元因子（`query_units`）、字面文件名与逐候选 `fields_mask`。调用前检查本地快照缓存指纹/SHA 与当前库标识/索引代次一致，未命中缓存时读取快照头；不一致或缺失时若服务不可达/超时先降级且不重建大快照，服务可达时在数据库锁外重建快照并继续；服务返回 `snapshot_stale`/`snapshot_unavailable` 时同样锁外重建并重试一次（若重建发现索引代次已在查询期间变化则降级进程内路径）。Core 必须核对响应 `ok`、`library_id`、`index_generation`、结果数 ≤ 请求 `limit`、`total_matched` 与 `truncated`/结果数一致性、字段合法性、`matched_terms` 最多 16 项/每项 ≤256 字符/无控制字符/归一化/去重/均属于请求词项，并逐项确认结果仍属于本次可见候选范围、`version_id` 等于当前版本、资产仍 `active` 且可读（按当前会话/访问范围/字段/OCR/权利规则），用本地词法重新评分并核对命中理由（复核针对返回项的自洽性与可见候选/当前版本/字段一致性，不重算完整本地匹配集；服务返回自洽子集时按返回项继续）：任何返回项被本地复核丢弃、`matched_terms` 与本地命中词项不一致、`truncated = true`、`total_matched` 与实际不一致或响应非法时，整次查询回退进程内词法路径并写稳定 note（避免截断/受限字段造成结果丢失）。通过复核的结果作为词法路由候选（`matched_terms` 仅使用经本地复核存在的词项），其余向量/过滤/融合/去重/排序/预览流程保持不变；会话/访问代次复核、索引代次复核、游标与 `conflict`/重试语义复用现有流程。服务不可达、超时（含总 deadline 超时与慢滴字节）、坏 JSON/协议错误、错误 `library_id`、非法/超大/不一致响应、截断、复核不一致、非环回 endpoint 当前不允许或持续陈旧时降级为进程内词法路径：只读查询不失败，`notes` 追加 `search_service_fallback: <reason>`（稳定 reason：`unavailable`、`timeout`、`protocol_error`、`response_too_large`、`invalid_response`、`snapshot_sync_failed`、`snapshot_stale`、`snapshot_unavailable`、`generation_changed`、`service_rejected`、`truncated`、`review_mismatch`、`endpoint_not_allowed`），`retrieval.search_service = { status: "fallback", index_generation?, reason }`；成功使用服务时 `notes` 追加 `search_service_used`，`retrieval.search_service = { status: "used", index_generation, snapshot_sha256 }`。服务调用与本地复核总时限 2 秒（连接、写入、读取循环共享同一 deadline）；只读查询不写审计/事件/索引代次，仅可能更新派生快照文件；服务调用不触发模型外部调用、预算或出域日志。
- **部署安全与一致性**：快照位于库目录受保护派生目录（与库目录同账户/ACL 边界），服务进程只读取该快照；服务与 Core 之间的请求不携带会话令牌或权限信息，服务输出永远经 Core 复核；快照包含当前活跃资产（含访问规则隐藏资产）的派生文本，但候选范围、字段掩码与复核阻止越权结果。默认部署在本机回环，跨主机必须通过 TLS 终止代理/SSH 隧道等受保护入口且每次使用复核显式开关；真实 TLS 终止代理、跨主机网络与 Windows/Arch 实机验证留待后续测试。发布归档与 Arch 包均包含 `shiori-search`，发布冒烟校验其存在、可执行、版本一致与 `--help` 参数。

### 8.69 冲突合并：`assets.merge_metadata` 与 `assets.merge_frame_structure`

#### `assets.merge_metadata`

- 通道：data/admin；最低档位：`metadata_write`（admin 绕过）；写命令，支持幂等键与 `dry_run`。
- 参数 `MetadataMergeParams { asset_id, base_revision, expected_revision, patch: MetadataPatch, choices?: [{field, decision: "local" | "current" | "manual", value?: JSON}], dry_run?: bool, approval_id?: string }`；未知字段、类型/长度错误按 §8.11 规则返回 `invalid_request`（`choices` 非法字段/重复/缺失人工值分别为 `unknown_field`/`duplicate_choice`/`missing_value`，人工值类型错误为 `invalid_type`/`too_long`/`invalid_value`/`self_relation`）；`approval_id` 不允许与 `dry_run` 同用（`not_allowed_with_dry_run`）。
- 前置（校验顺序）：隐藏/不存在/已清除资产 `not_found`；回收站资产 `conflict`/`asset_not_active`；`expected_revision` 不等当前 `metadata_revision` 返回 `stale_revision`（`details.current = {metadata_revision, metadata}`）；`base_revision` 不在 1–当前修订返回 `invalid_request`/`invalid_base_revision`（附 `current_revision`）；补丁涉及不可读字段 `out_of_scope`/`field_out_of_scope`。
- 合并：从 `metadata_history` 重建 `base_revision` 的描述字段，`local` 为 `patch` 应用到 base 的结果，`current` 为当前权威字段；逐字段（`title`/`summary`/`description`/`category`/`series`/`applicable_scenes`/`avoid_scenes`/`notes`/`tags`/`relations`，不含 `collections`）判定：local 未改保留 current；local 改而 current 未改取 local；双方都改且相等无冲突；双方都改且不同为冲突。`choices` 仅允许出现在冲突字段（否则 `invalid_request`/`field_not_conflicting`）；`manual` 必须提供值（可 `null` 清空），按字段类型校验并经标签归一化/关系种类与自引用校验。缺失决定收集未解决冲突。
- 结果 `MetadataMergeResult { asset_id, base_revision, expected_revision, dry_run, status: "merged" | "would_merge" | "no_changes" | "would_no_changes" | "needs_resolution", conflicts: [{field, base, local, current}], applied_fields: string[], decisions: [{field, decision, chosen_value?}], revision?, metadata? }`。`conflicts` 仅列未解决冲突；`needs_resolution` 不写权威、不记幂等/审计/事件/决定，返回当前可读元数据；全部解决后若结果等于 current 返回 `no_changes`/`would_no_changes`（不写决定），否则 `merged`/`would_merge`。`dry_run` 返回当前元数据视图；成功合并返回新修订元数据视图；所有响应元数据/冲突/决定/字段列表按调用方 ACL 过滤，隐藏字段不参与、不返回。
- 写入：`merged` 经既有元数据提交路径（`metadata_write` 来源/复核、字段策略、人工值保护、关系目标存在性、历史、审计 `assets.merge_metadata`、outbox、分析钩子、事件 `asset.metadata_merged`、索引代次）写入新修订；字段策略对补丁涉及字段生效（admin 绕过；`no_changes` 仍校验触及字段策略并按需返回受限字段审批信息），人工值保护对最终变更字段生效。受限字段可经 `approval.request` 动作 `assets.merge_metadata` 或拒绝错误返回的 `approval_id` 由管理员批准后携带 `approval_id` 重试执行（一次性消耗、执行前复核修订/权限/预览/过期/会话状态，§8.41）。同事务写入 `conflict_decisions`（`kind = "metadata"`、`base_ref = base_revision`、`expected_ref = expected_revision`、`result_ref = 新修订`，`choices_json` 为每个合并计划字段（即 local 相对 base 有改动且已解决的字段，含自动采用与冲突选择）`{field, base, local, current, final, decision}` 数组，`actor_json`、`detail_json` 记录完整决定与真实值）。权威审计、冲突决定与事件存储及幂等结果保存完整决定/字段值；响应边界和 `events.read`/`events.watch` 按调用方当前 ACL 过滤（隐藏字段不参与、不返回，`relations` 目标裁掉不可读资产）；权限放宽后同幂等键重放按当前 ACL 返回已恢复的完整字段。`dry_run` 不记录幂等、不创建审批。
- 错误：`invalid_request`、`not_found`、`stale_revision`、`conflict`、`out_of_scope`、`capability_required`、`unauthenticated`。

#### `assets.merge_frame_structure`

- 通道：data/admin；最低档位：`full_content_write`（admin 绕过）；写命令，支持幂等键与 `dry_run`。
- 参数 `FrameStructureMergeParams { asset_id, base_version_id, expected_version_id, frame_structure: FrameStructureSpec, choices?: [{field?, decision?: "local" | "current" | "manual", value?: JSON}], dry_run?: bool }`；`choices` 仅作为决定记录（缺省 `decision = "manual"`），按原样归一化回显并写入 `choices_json`，不参与结构计算。
- 前置：不存在/已清除 `not_found`，回收站 `conflict`/`asset_not_active`，隐藏资产 `not_found`；`base_version_id` 必须属于该资产（否则 `invalid_request`/`invalid_base_version`）；`expected_version_id` 必须等于当前版本（否则 `stale_version`，`details.base_version_id` 与 `details.current = {asset_id, current_version_id, version_number, frame_structure_summary}`）。
- 合并：按当前版本 FileRef 与 `assets.set_frame_structure` 相同规则规范化并校验 `frame_structure`，计算与当前版本的结构差异。`dry_run` 返回 `would_merge`（有差异）或 `would_no_changes`（无差异），带 `summary`/`diff`，不创建版本、不写决定/审计/事件。正式提交经结构更新逻辑创建不可变新版本（`origin = structure_update`、版本号递增、复用 FileRef/Blob、旧版本保留、当前版本更新、默认序列/预览/索引/搜索失效与重建），递增索引代次并写审计 `assets.merge_frame_structure`、事件 `asset.version_created` 与 `asset.frame_structure_merged`（含 `base_version_id`/`expected_version_id`/`previous_version_id`/`version_id`/`summary`/`diff`/`decisions`/`actor`），同事务写入 `conflict_decisions`（`kind = "frame_structure"`、`base_ref = base_version_id`、`expected_ref = expected_version_id`、`result_ref = 新 version_id`，`choices_json = {summary, diff, choices}`，`actor_json`、`detail_json`）。无差异返回 `no_changes` 不建版本/决定。
- 结果 `FrameStructureMergeResult { asset_id, base_version_id, expected_version_id, dry_run, status: "merged" | "would_merge" | "no_changes" | "would_no_changes", version_id?, version_number?, summary?, diff?, decisions }`；`summary` 为归一化 `FrameStructureSummary`，`diff` 为当前版本到合并结构的 `FrameStructureDiff`。幂等键重放返回原结果，当前访问隐藏资产返回 `not_found`。
- 错误：`invalid_request`、`not_found`、`stale_version`、`conflict`、`unsupported_type`、`out_of_scope`、`capability_required`、`unauthenticated`。

### 8.70 冲突决定查询：`admin.conflict_decisions.list`

- 通道：仅 admin；只读；参数 `ConflictDecisionListParams { asset_id?: string, kind?: "metadata" | "frame_structure", limit?: u32, cursor?: string }`（`limit` 默认 50 范围 1–200；`cursor` 为上页最后一条 `decision_id`，未知游标 `invalid_request`/`invalid_cursor`）。按 `(created_at DESC, decision_id DESC)` 返回 `ConflictDecisionListResult { decisions: ConflictDecisionView[], has_more: bool, next_cursor? }`；`ConflictDecisionView { decision_id, asset_id, kind, base_ref, expected_ref, result_ref?, choices: object[], actor: object, created_at, detail: object }`。


### 8.71 工作区控制层、Hub state v2 与 CLI `workspace`（非 Core API 真源摘要）

- **Core 契约不变**：应用版本 0.4.0 的多库工作区只位于本地控制层 `shiori-hub`（与 `shiori` CLI、`shiori-mcp` 工作区模式），不新增或修改任何 Core API 方法、通道、鉴权、会话、权限、访问规则、字段策略、检索、DTO 或库 schema；库 schema 保持 v23（无迁移），`server.info` 与既有方法语义完全不变。MCP 工具表保持 21 个与档位 13/15/21；工作区模式只暴露 13 个只读工具（由适配器约束，见 MCP 契约）。单库 MCP、CLI、桌面业务路径与 Core 语义不变。
- **Hub 状态 schema v2**：`hub.json` 的 `schema_version` 升级为 2（`HUB_STATE_SCHEMA_VERSION = 2`），新增 `workspaces: WorkspaceRecord[]`（缺省空数组），保留既有库注册、租户配额、传输记录、主体配置与审计字段。`WorkspaceRecord { id, name, tenant_id, libraries: WorkspaceLibrary[], default_library, created_at, updated_at }`，`WorkspaceLibrary { library_alias, library_id }`：`id` 匹配 `[A-Za-z0-9._-]{1,64}` 且在 Hub 状态中按租户隔离（当前租户内唯一）；`name` 为 trim 后 1–120 字符（创建时缺省取 `id`）；`libraries` 非空、`library_alias` 与 `library_id` 均不得重复、每项必须对应当前租户已注册库且别名/库 ID 与当前注册快照一致；`default_library` 必须是 `libraries` 中的 `library_alias`（创建时缺省取列表首项，更新时缺省保留原默认库）；时间戳为 RFC3339 UTC。
- **兼容迁移与拒绝**：新版本加载 schema v1 `hub.json` 或从 v1 备份恢复时保留全部既有字段并补 `workspaces: []`，下次写入保存为 v2；旧版（v1）Hub 遇到 schema v2 必须按不支持的 schema 报错拒绝，不得回退旧备份或覆盖写回而丢失 `workspaces`。v2 不降级；状态读改写仍使用跨进程文件锁、临时文件 fsync 原子替换与上一版本备份。
- **操作与稳定错误**：Hub 方法 `workspace_list` / `workspace_get` / `workspace_create` / `workspace_update` / `workspace_delete` / `workspace_status`，均按当前 `tenant_id` 隔离；`workspace_list` 仅返回当前租户工作区（按 `id` 排序）。类型：`WorkspaceListResult { workspaces }`、`WorkspaceGetResult { workspace }`（create/update 同形）、`WorkspaceDeleteResult { workspace_id, deleted }`、`WorkspaceStatusResult { workspace_id, name, tenant_id, default_library, libraries }`、`WorkspaceLibraryStatus { alias, library_id, name?, default, online, library_path, runtime_dir, served_library_id?, schema_version?, server?, matches_registration?, error_code?, error? }`、`WorkspaceCreateParams { id, name?, libraries: Vec<String>, default_library? }`、`WorkspaceUpdateParams { name?, libraries?, default_library? }`（工作区 ID 作为操作参数；更新后默认库必须属于结果列表）。稳定错误：非法 ID `invalid_request`（`field = "id"`，`reason = "invalid_workspace_id"`）；名称非法 `invalid_request`（`field = "name"`，`reason = "invalid_value"`）；重复 ID `conflict`（`reason = "workspace_exists"`，同租户）；未知工作区 `not_found`（`reason = "workspace_not_found"`，不泄露其他租户）；空库列表 `invalid_request`（`field = "libraries"`，`reason = "empty_libraries"`）；空/非法库规格 `invalid_library_spec`；重复库 `duplicate_library`；库未注册或快照库 ID 不匹配 `library_mismatch`（`reason = "workspace_library_missing"`）；快照别名与注册别名不符 `library_mismatch`（`reason = "workspace_library_alias_changed"`）；默认库不属于列表 `invalid_request`（`field = "default_library"`，`reason = "default_library_not_member"`）。创建/更新/删除在当前租户写 Hub 审计 `workspace.created`/`workspace.updated`/`workspace.deleted`（detail 含 `workspace_id`/`tenant_id`/`name`/`default_library`/`libraries` 与 RFC3339 时间，不记录令牌）。`workspace_status` 不读取 admin 令牌，逐库探测并返回在线/库身份/`error_code`/`error` 等诊断，单库失败不使整体失败。`library_remove` 若被当前租户任一工作区引用，必须拒绝：`conflict`（`details.reason = "workspace_reference"`，`details.workspace_ids` 与 `details.workspaces` 列出引用工作区 ID）且不删除注册。
- **CLI**：顶层 `shiori workspace list|get|create|update|delete|status`，全局 `--hub-dir`、`--tenant`、`--json` 生效；`create <ID> --libraries <A,B|repeat> [--default <ALIAS_OR_ID>] [--name <NAME>]`（ID 也可用 `--id <ID>`），`update <ID> [--libraries ...] [--default ...] [--name ...]` 与 `get/delete/status <ID>`（ID 位置参数或 `--workspace <ID>`/`--id <ID>` 别名）；`--libraries` 在 create 必填、update 可选，接受当前租户库别名或库 ID（逗号分隔或重复），保存 `{library_alias, library_id}` 快照并把默认库归一化为成员别名；JSON 输出 Hub 结果类型（`WorkspaceListResult`/`WorkspaceGetResult`/`WorkspaceDeleteResult`/`WorkspaceStatusResult`），文本输出稳定摘要；参数/校验类错误（`invalid_request`/`unknown_library`/`out_of_scope`）退出码 `2`，其余 Hub 操作失败（`conflict`/`not_found`/`library_mismatch` 等）退出码 `1`，错误消息不泄露令牌或其他租户工作区。既有 `shiori hub ...` 命令与状态语义不变。工作区 MCP 与桌面默认使用 Hub 默认租户 `default`；其他租户工作区经 CLI 全局 `--tenant` 管理（0.4.0 桌面/MCP 不提供租户选择）。
- **共享检索与服务类型**：Hub 多库检索聚合（RRF `weight / (60 + rank)`、内容指纹去重、`duplicate_sources`/`shared_version_id`、`coverage`、`index_generations`、绑定工作区/库集合/主体/查询/过滤/limit/result_level/preview/各库 `index_generation` 的游标与 `cursor_mismatch`/`index_generation_changed`/`library_offline` 冲突）抽成共享类型与函数（`SearchCursor`、`WorkspaceSearchScope`、`encode_search_cursor`、`decode_search_cursor`、`search_libraries` 及基于可注入 data 会话提供者的 `Hub::search_workspace_with_provider` / `Hub::search_workspace_data_only`），供 `shiori-mcp` 工作区模式与桌面工作区搜索复用；仅本地 data 端点、不读 admin 令牌的自动只读会话由 `open_data_only_session`（及 MCP 工作区会话逻辑）提供，Hub 对仅 TCP 注册/仅 TCP 描述符运行时返回 `library_offline`/`data_only_unsupported`。工作区模式 MCP 的启动、选择器、归属、URI、HTTP 令牌与错误语义以 MCP 契约为准。
## 9. 帧结构、样本与预览指纹

### 9.1 网格、帧键、显式帧与 manifest

`ImportManifestItem` 与 `ReplaceContentParams` 公共扩展：

```ts
{
  source: string;                       // 主文件；相对授权导入根，`/` 分隔，位于根内
  files?: [{
    role: FileRole;                     // 不得为 `primary`；除 primary 外可重复
    source: string;                     // 附加文件，规则同 source
    name?: string;                      // 显示名；省略取 source 文件名
  }];                                   // 按角色在 files[] 中出现的顺序分配 0 起始 ordinal
  metadata?: MetadataFields;            // 仅导入 manifest：title/summary/description/category/series/applicable_scenes/avoid_scenes/notes/tags
  placement?: Placement;                // 导入 manifest：规范化库内位置路径，省略默认 `/`（上传导入默认会话目标位置）
  frame_structure?: FrameStructureSpec; // 省略默认 { mode: "single" }
}
```

`FrameStructureSpec`：

```ts
{
  mode: "single" | "grid" | "explicit" | "files" | "none"; // none 用于非帧资产，仅允许省略其他字段
  grid?: {
    columns: u32, rows: u32,
    origin: [i32; 2],                   // 像素坐标，必须 >= 0
    cell: [u32; 2],                     // 单元宽高，> 0
    gap: [u32; 2],                      // 间隙，允许 0
    order: "row_major" | "column_major"
  };
  empty_keys?: string[];                // 仅 grid：已确认空槽的帧键
  frames?: [{
    key: string,                        // 非空（去除首尾空白后非空）、唯一
    source_file?: FileRole,             // 默认 `primary`；与 source_file_ordinal 一起必须存在
    source_file_ordinal?: u32,          // 默认 0，按该角色在 files[] 中的 0 起始序号
    rect?: { x: u32, y: u32, width: u32, height: u32 }, // explicit 必填；files 省略时为该文件整图
    rotated?: boolean,                  // 默认 false；显式 false 归一化为省略；见下
    trim?: { x: u32, y: u32, width: u32, height: u32 },
    source_size?: { width: u32, height: u32 },
    pivot?: { x: i32, y: i32 },
    empty?: boolean                     // 默认 false
  }];                                   // 仅 explicit/files：必填且非空
  sequences?: [{                        // grid/explicit/files 必填且非空
    name: string,                       // 非空、唯一
    frames: string[],                   // 非空，帧键必须存在；允许重复
    fps?: number,                       // 正有限数（≤ 1000）；与 frame_durations_ms 二选一
    frame_durations_ms?: u32[],         // 非空，长度等于 frames，每项 > 0；与 fps 二选一
    loop: boolean,                      // 必填
    pivot?: { x: i32, y: i32 }
  }];
}
```

- 帧键（grid）：按数量 `n = columns * rows`，宽度 `w = max(2, n-1 的十进制位数)`，键为 `format!("f{:0w$}", index)`。8 个槽位为 `f00`..`f07`；100 个以上槽位自然扩展宽度（100 个为 `f00`..`f99`，101 个为 `f000`..`f100`）。
- 网格坐标（`row_major`）：`index = row * columns + column`；`column_major`：`index = column * rows + row`。`rect = { x: origin_x + column*(cell_w + gap_x), y: origin_y + row*(cell_h + gap_y), width: cell_w, height: cell_h }`。全部使用整数计算，不隐式取整。
- 越界校验：按索引顺序检查每个槽位；首个 `x + cell_w > source_width` 或 `y + cell_h > source_height` 的槽位触发 `grid_out_of_bounds`，错误 details 带该槽位位置。`extent_x = origin_x + columns*cell_w + (columns-1)*gap_x` 小于 `source_width` 时（同理 `extent_y`）产生 `grid_margin_unused` 警告（`details` 含 `right_margin`/`bottom_margin`），剩余像素不生成额外槽位、不被裁剪进帧矩形。
- `none`：仅用于非 PNG 非帧资产，生成空 FrameMap（`frames: []`、`slot_count = 0`、无序列/无单元格）；对 PNG 主文件返回 `invalid_request`（`reason = "frame_structure_not_applicable"`）。
- `single`：不允许 `grid`/`empty_keys`/`frames`/`sequences`（提供则逐项 `invalid_request`，`reason = "not_allowed_in_single"`）；生成 `FrameMap { mode: "single", frames: [f00 rect=(0,0,primary_width,primary_height)] }`，`slot_count = 1`，`cell_width = primary_width`，`cell_height = primary_height`，没有 Sequence，因此 `playback_frame_count`/`fps`/`loop`/`total_duration_ms` 为空。
- `grid`：不允许 `frames`（`reason = "not_allowed_in_grid"`）；帧的 `source_file` 固定为 `primary`（ordinal 0）；`cell`/`columns`/`rows` 必须 > 0，`origin` 必须 >= 0；`columns * rows` 超过 `MAX_GRID_SLOTS = 1,048,576`（或乘法溢出）返回逐项 `invalid_request`（`field = "grid"`、`reason = "out_of_range"`）；每帧 `rect` 从网格计算。
- `explicit` / `files`：不允许 `grid`/`empty_keys`（`reason = "not_allowed_in_explicit"` / `"not_allowed_in_files"`）；`frames` 缺失为 `missing_field`，空列表为 `empty_frames`；`sequences` 规则同 `grid`。
  - 帧键：空或纯空白 `key` → `invalid_value` / `empty_frame_key`；重复键 → `duplicate_frame_key`（details 含 `slot_index`、`frame_key`）。
  - `source_file` / `source_file_ordinal`：`source_file` 省略按 `primary`，`source_file_ordinal` 省略按 0；`primary` 只在 ordinal 0 存在。`(source_file, source_file_ordinal)` 不在版本 FileRef 中（`primary` ordinal 0 + `files[]` 按角色分配的 ordinal）→ `unknown_source_file`（details 含 `slot_index`、`frame_key`、`source_file`、`source_file_ordinal`）。
  - `rect`：`explicit` 必须提供，否则 `missing_frame_rect`（field `rect`，details 含 `slot_index`、`frame_key`、`source_file_ordinal`）；`files` 省略时取该源文件的整图矩形 `(0,0,file_width,file_height)`。`width`/`height` 必须 > 0，否则 `invalid_frame_rect`；`rect` 超出对应文件边界（`x + width > file_width` 或 `y + height > file_height`）→ `frame_out_of_bounds`（details 含 `slot_index`、`frame_key`、`source_file`、`source_file_ordinal`、`rect`、`source_width`、`source_height`，其中宽高为该源文件尺寸）。
  - `rotated`：默认 false，显式 `false` 归一化为省略（`None`）；归一化后的 `FrameView`、指纹、缓存键与 `preview_id` 对省略与显式 false 完全一致。`true` 表示源 `rect` 内像素在显示/预览时顺时针旋转 90°；旋转后内容尺寸为 `(content_w, content_h) = (rect.height, rect.width)`，否则为 `(rect.width, rect.height)`。`rect` 始终是源文件坐标（旋转前）。
  - 未裁边显示尺寸 `U = source_size`；省略 `source_size` 时 `U = (content_w, content_h)`。`source_size` 的 `width`/`height` 必须 > 0，否则 `invalid_source_size`。
  - `trim`（可选）：在 `U` 坐标系中的内容位置矩形（`x`/`y` 为内容在未裁边帧中的左上位置）。`trim` 宽高必须 > 0（`invalid_trim`），必须满足 `trim.x + trim.width <= U.width` 且 `trim.y + trim.height <= U.height`（`trim_out_of_bounds`），且 `trim.width`/`trim.height` 必须等于 `(content_w, content_h)`（`trim_size_mismatch`）。省略 `trim` 时内容放置在 `(0,0)`，并要求 `(content_w, content_h) <= U`（否则 `source_size_too_small`）。
  - `pivot`（可选）：相对未裁边帧 `U` 的坐标，必须满足 `0 <= x <= U.width` 且 `0 <= y <= U.height`，否则 `pivot_out_of_bounds`。
  - `empty`：默认 false；`empty = true` 的槽位保留几何并仍渲染占位格/编号，显示画布按 §9.3 规则为全透明。显式/多文件模式不使用 `empty_keys`。
  - 上述显式/多文件帧级校验错误（`empty_frame_key`、`duplicate_frame_key`、`missing_frame_rect`、`invalid_frame_rect`、`unknown_source_file`、`invalid_source_size`、`invalid_trim`、`trim_size_mismatch`、`trim_out_of_bounds`、`source_size_too_small`、`pivot_out_of_bounds` 等）的 details 均含 `source_file_ordinal`。
- 空槽与警告：`empty` 槽位（或 grid 的 `empty_keys`）仍在 FrameMap 中；`slot_count` 包含它；序列可引用或不引用。警告码：`empty_slot_not_in_sequence`、`sequence_includes_empty_frame`、`grid_margin_unused`（仅 grid）；导入预演还会在草稿预览超出画布预算被跳过时追加 `draft_preview_skipped`（见 §8.8）。
- 序列：`name` 非空且唯一；`frames` 非空且全部引用现有帧键；`loop` 必填；`pivot` 可选。计时字段必须且只能提供其一：
  - 仅 `fps`：必须有限、`> 0` 且 `<= 1000`，否则 `invalid_fps`。
  - 仅 `frame_durations_ms`：长度必须等于 `frames.len()`（`frame_durations_length_mismatch`，details 含 `expected`、`actual`），每项必须 > 0（`invalid_frame_duration`，details 含 `position`）。
  - 两者都缺 → `timing_required`（field `fps`）；两者都提供 → `timing_conflict`（field `frame_durations_ms`）。相关 details 均含 `sequence_index`。
- 默认序列：存在名为 `default` 时取它，否则取第一条；`frame_structure_summary` 由默认序列得出 `playback_frame_count`、`fps?`、`frame_durations_ms?`、`loop?`、`total_duration_ms?` 和 `default_sequence?`。`total_duration_ms`：FPS 序列为 `playback_frame_count * 1000 / fps`，逐帧时长序列为 `sum(frame_durations_ms)`；无序列时省略。

### 9.2 合成样本 A–D 与预期清单

样本源文件位于测试或 `.scratch/` 临时导入根下的四棵子目录，文件名均为 `upward_burst.png`（A/B/C 字节完全相同，D 为独立字节）：

| 代号 | 相对路径 | 源图 | 槽位/空槽 | Sequence | 判定 |
|---|---|---|---|---|---|
| A | `a/upward_burst.png` | 256×128 RGBA PNG；4×2、原点 (0,0)、cell 64×64、gap 0、row_major；灰白爆发从下向上展开；透明背景，有实际透明像素 | 8 槽 `f00`..`f07`，`f07` 为空槽 | `default`: `f00`..`f06`（7 帧），12.0 FPS，`loop=false` | 目标：匹配“向上爆发”并满足全部显式过滤条件 |
| B | `b/upward_burst.png` | 与 A 共用完全相同源字节（同 SHA-256） | 同 A，`f07` 空槽 | `default`: `f00`..`f07`（8 帧，末尾含空帧 `f07`），12.0 FPS，`loop=false` | 排除：播放帧数 8 ≠ 7（序列含 `f07`） |
| C | `c/upward_burst.png` | 与 A 共用完全相同源字节 | 同 A，`f07` 空槽 | `default`: `f00`..`f06`（7 帧），12.0 FPS，`loop=true` | 排除：循环为真，要求单次播放 |
| D | `d/upward_burst.png` | 同名静态图；64×64 RGBA PNG，含 Alpha 通道但所有像素 Alpha=255 | 单图视图 `f00` 覆盖全图，`slot_count=1`，无空槽 | 无 Sequence（播放帧数/FPS/循环未知） | 排除：无实际透明像素；静态单图没有序列事实 |

固定预期值（与 `crates/shiori-core/tests/fixtures/sample_expectations.json` 一致，供生成器变更回归）：

- A/B/C：`source_sha256 = 04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d`，`size_bytes = 5347`，`source_width = 256`，`source_height = 128`，`has_alpha_channel = true`，`total_pixel_count = 32768`，`transparent_pixel_count = 30402`，`is_fully_opaque = false`。
- D：`source_sha256 = 319b53160e0bd5ce163eb8c4497b70d952ff9aca619687a7e0c950b696d7bc8d`，`size_bytes = 8249`，`source_width = 64`，`source_height = 64`，`has_alpha_channel = true`，`total_pixel_count = 4096`，`transparent_pixel_count = 0`，`is_fully_opaque = true`。
- 源像素 RGBA8 SHA-256（按源矩形裁切、straight alpha、行优先）：

| 槽位 | 矩形 `(x,y,w,h)` | A/B/C 像素 SHA-256 | 说明 |
|---|---|---|---|
| `f00` | `(0,0,64,64)` | `3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52` | 非空 |
| `f01` | `(64,0,64,64)` | `2b4bd25b83fef3767f27a3ea2496b5a94eb1fdbe42bfe1d3b9713a4ddf665104` | 非空 |
| `f02` | `(128,0,64,64)` | `6b81b27b943fc5d8eb2f7263388c128ea7b5b0fe425b0c8553925468564772eb` | 非空 |
| `f03` | `(192,0,64,64)` | `2d511a289c7378aafd4ce5aaf288aea6ae0a0b0522064cd10127fa95525c08e9` | 非空 |
| `f04` | `(0,64,64,64)` | `43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c` | 非空；`f04=(0,64,64,64)` |
| `f05` | `(64,64,64,64)` | `4f392fdb4787806faebd80787c4933fafceaf1af951cd953652105b415ef1594` | 非空 |
| `f06` | `(128,64,64,64)` | `8cb1064e2eb3576148dd2350986a8d24b802e86f1c442e7986f178452db511a5` | 非空 |
| `f07` | `(192,64,64,64)` | `4fe7b59af6de3b665b67788cc2f99892ab827efae3a467342b3bb4e3bc8e5bfe` | 空槽；`f07=(192,64,64,64)`，全透明 |
| D `f00` | `(0,0,64,64)` | `4f9a7f218c8cf9979b1f53add76f85ab58fd7ac6cdd0a6037db706c75f74eadf` | 全不透明 |

- 搜索场景：`query = "向上爆发"`，`filters = {"transparent": true, "cell_size": {"width": 64, "height": 64}, "playback_frame_count": 7, "fps": 12.0, "loop": false}`。预期仅 A 命中；B 失败条件 `playback_frame_count`；C 失败条件 `loop`；D 失败条件 `transparent`、`playback_frame_count`、`fps`、`loop`（后三项为未知事实）。A/B/C/D 的 metadata 标题与标签相同（`title = "向上爆发"`，`tags = ["向上爆发","灰白","爆发"]`），使播放规格和实际透明度决定结果。
实际 CLI 语法由阶段 1.1 确定；导入 manifest 字段以本节为准，CLI 通过同一字段与 Core 的 `assets.import.plan`/`commit` 交互。校验器必须能分别判定：
  1. 搜索条件：按上述未知事实语义判定，A 命中，B/C/D 按各自失败条件排除；
  2. 帧位置：A/B/C 的 `f04=(0,64,64,64)`、`f07=(192,64,64,64)` 及其像素摘要；
  3. 源文件：源字节 SHA-256 与样本匹配；
  4. 混合证据：把 B 的版本引用与播放信息（8 帧含 `f07`）搭配 A 的原图字节（两者哈希相同）时校验失败，报告版本/播放列表不符；校验器不能只看源文件哈希。

A–D 导入 manifest 片段（完整可解析 JSON 见 `crates/shiori-api/tests/contract_examples.rs` 的 `import_manifest_and_commit_dtos`）：

```json
{
  "items": [
    {
      "source": "a/upward_burst.png",
      "metadata": { "title": "向上爆发", "summary": "灰白能量从下向上展开的序列", "description": "向上爆发系列，灰白能量从底部向上展开。", "tags": ["向上爆发", "灰白", "爆发"] },
      "frame_structure": {
        "mode": "grid",
        "grid": { "columns": 4, "rows": 2, "origin": [0, 0], "cell": [64, 64], "gap": [0, 0], "order": "row_major" },
        "empty_keys": ["f07"],
        "sequences": [{ "name": "default", "frames": ["f00","f01","f02","f03","f04","f05","f06"], "fps": 12.0, "loop": false }]
      }
    },
    {
      "source": "b/upward_burst.png",
      "metadata": { "title": "向上爆发", "summary": "灰白能量从下向上展开的序列", "description": "向上爆发系列，灰白能量从底部向上展开。", "tags": ["向上爆发", "灰白", "爆发"] },
      "frame_structure": {
        "mode": "grid",
        "grid": { "columns": 4, "rows": 2, "origin": [0, 0], "cell": [64, 64], "gap": [0, 0], "order": "row_major" },
        "empty_keys": ["f07"],
        "sequences": [{ "name": "default", "frames": ["f00","f01","f02","f03","f04","f05","f06","f07"], "fps": 12.0, "loop": false }]
      }
    },
    {
      "source": "c/upward_burst.png",
      "metadata": { "title": "向上爆发", "summary": "灰白能量从下向上展开的序列", "description": "向上爆发系列，灰白能量从底部向上展开。", "tags": ["向上爆发", "灰白", "爆发"] },
      "frame_structure": {
        "mode": "grid",
        "grid": { "columns": 4, "rows": 2, "origin": [0, 0], "cell": [64, 64], "gap": [0, 0], "order": "row_major" },
        "empty_keys": ["f07"],
        "sequences": [{ "name": "default", "frames": ["f00","f01","f02","f03","f04","f05","f06"], "fps": 12.0, "loop": true }]
      }
    },
    {
      "source": "d/upward_burst.png",
      "metadata": { "title": "向上爆发", "summary": "向上爆发静态图", "description": "同名静态图，图案从下向上展开，全部不透明。", "tags": ["向上爆发", "灰白", "爆发"] },
      "frame_structure": { "mode": "single" }
    }
  ]
}
```

### 9.3 预览布局、缓存键与指纹

**预览布局（处理器 `shiori-frame-preview` / 版本 `1`，MVP 默认）**

- 单位均为像素：外边距 `margin = 8`，格子间距 `gap = 8`，标签区高度 `label_height = 16`。每帧按未裁边显示尺寸 1:1 绘制，不缩放、不重采样。
- 一帧的未裁边显示尺寸 `(w, h) = U`（见 §9.1：`source_size`，否则旋转后的 `rect` 尺寸）。`cell_width = max(所有帧 w)`，`cell_height = max(所有帧 h)`；每格总高 `label_height + cell_height`（标签区在内容上方）。
- 预览帧按索引 `i` 排列，列数 `columns`（见 `previews.get` 规则）：
  - `col = i % columns`，`row = i / columns`；
  - `preview_rect = { x: margin + col*(cell_width+gap), y: margin + row*(label_height+cell_height+gap) + label_height, width: w, height: h }`；
  - 清单 `width = 2*margin + columns*cell_width + (columns-1)*gap`；`rows = ceil(n/columns)`；`height = 2*margin + rows*(label_height+cell_height) + (rows-1)*gap`。
  - `filmstrip` 固定单行（等价 `columns = n`）；`contact_sheet`/`slot_overlay` 按 `columns`；`frame` 为单帧单列布局。
- 每个格子以底色填充整个格子（含标签区和 `preview_rect` 区域）：`checkerboard` 为 8×8 像素交替 `#CCCCCC`/`#FFFFFF`；`light` 为 `#F5F5F5`；`dark` 为 `#202020`。源像素按 straight alpha 以 source-over 合成到底色上，仅使用 `preview_rect` 覆盖的帧画布，不改变其他格子像素。
- **空帧**：显示画布为帧的未裁边显示尺寸 `frame_size`（§9.1，`source_size` 优先，否则按 `rotated` 处理后的 `rect` 尺寸）的完全透明 RGBA8 画布（所有字节为 0）；`pixel_sha256` 对这块透明画布计算。预览渲染只填充格子底色并绘制编号，不读取、不合成任何源像素（即使 `rect` 指向不透明源区域）；这与全透明画布合成到底色的结果一致。
- 帧画布合成规则（`rotated`/`trim`/`source_size` 与多文件帧共用）：从该帧 `(source_file, source_file_ordinal)` 指向的源文件解码像素；取 `rect` 区域；若 `rotated = true` 将该区域顺时针旋转 90° 得到 `(content_w, content_h)`；在尺寸为 `U` 的透明帧画布上把内容放到 `(trim.x, trim.y)`（无 `trim` 时放到 `(0,0)`），其余像素透明。`preview_rect` 尺寸等于 `U`，帧画布在 `preview_rect` 内以 straight alpha 合成到底色。空帧跳过源像素并直接使用上述全透明画布。
- 标签区绘制十进制编号 `label = index + 1`（1 起始），字体为处理器版本内的固定点阵/固定字形；标签像素位于标签区，不覆盖 `preview_rect`。清单同时给出 `index`（0 起始）、`label`（1 起始）和 `frame_key` 的映射；联络表按行优先 `index` 顺序放置。空帧仍显示占位格与编号（内容区域按透明像素合成底色）。
- `time_ms`：帧属于序列播放列表时，为从播放开始到该帧的毫秒数：`sum(此前帧时长)`；FPS 序列每帧时长 `1000.0/fps`（第 k 个播放位置为 `k * 1000.0 / fps`），逐帧时长序列第 k 个位置为前 k 个 `frame_durations_ms` 之和；不依赖序列的预览（`frame`、`slot_overlay`、无序列 `contact_sheet`）省略 `time_ms`。
- `PreviewFrame` 字段：`index`、`label`、`frame_key`、`empty`、`time_ms?`、`source_rect`、`preview_rect`、`fingerprint`、`pixel_sha256`，以及向后兼容的可选字段 `source_file?`、`source_file_ordinal?`（默认 0，省略时为 0）、`rotated?`、`trim?`、`source_size?`、`pivot?`（新版本清单填写来源文件角色/序号与帧几何；旧清单缺失时按 `primary`、ordinal 0 与省略几何处理）。`source_rect` 为源文件中的 `rect`（旋转前），`preview_rect` 尺寸为 `U`。

**帧像素摘要与帧指纹**

- `pixel_sha256`：对上述帧画布（尺寸 `U`，straight alpha、行优先、`width*height*4` 字节、不叠加底色、不缩放）计算的 SHA-256，小写十六进制。标准帧（无旋转/裁边/`source_size`）与源矩形原始像素 RGBA8 摘要一致；空帧按上述全透明显示画布计算。用于逐帧核对源像素。
- `fingerprint`：版本化证据摘要，格式 `fp1_` + 64 位小写十六进制，输入为以下 UTF-8 文本（字段以 `\n` 分隔，末尾无额外换行）的 SHA-256：
  ```text
  shiori-frame-fingerprint-v1
  <该帧 source_file 的源文件 Blob SHA-256>
  <version_id>
  <frame_key>
  x=<source_rect.x>;y=<source_rect.y>;width=<source_rect.width>;height=<source_rect.height>
  <sequence.name 或 "-">
  <sequence.frames 以 "," 连接 或 "-">
  <fps 以 "{:.3}" 格式化；逐帧时长为 "ms=<d1>,<d2>,..."；无序列或静态图为 "-">
  <"true" 或 "false" 或 "-">
  ```
  以下可选行仅当帧对应字段存在时依次追加（用于区分旋转/裁边/逻辑尺寸/pivot）：
  ```text
  rotated=<"true" 或 "false">
  trim=x=<x>;y=<y>;width=<w>;height=<h>
  source_size=width=<w>;height=<h>
  pivot=x=<x>;y=<y>
  source_file_ordinal=<n>
  ```
  `source_file_ordinal` 行仅在该帧 `source_file_ordinal` 非 0 时追加；`rotated` 行仅在归一化后为 `true` 时追加（省略与显式 false 归一化相同，不产生该行）。序列字段在预览帧来自 Sequence 时填写该序列名称与完整播放列表；否则填 `-`。多文件帧使用该帧 `(source_file, source_file_ordinal)` 指向文件的 Blob SHA-256。指纹用于校验引用是否仍指向同一版本/几何/序列证据，不是权限令牌。帧级派生与写入前检查须携带 `asset_id`、`version_id`、`frame_key` 与指纹。

**预览 ID 与缓存键**

- 缓存键由以下确定性数据构成：`processor {id, version}`、`preview kind`、`background`、`asset_id`、`version_id`、`primary` 文件 Blob SHA-256 与 `source_width`/`source_height`、所用 FrameMap 帧（键、源矩形、空标志；存在时附加 `source_file`、`source_file_ordinal`（仅非 0 时）、`rotated`（仅归一化后为 `true` 时）、`trim`、`source_size`、`pivot`）与序列定义（名称、播放帧列表、FPS/逐帧时长、循环）、布局参数（`columns`、`margin`、`gap`、`label_height`）。版本含有附加文件时，缓存键另含按 `file_refs` 顺序的 `files[]`（`role`、`ordinal`（仅非 0 时）、`blob_sha256`、`width`、`height`）。单文件且标准帧的缓存键形状与旧版本一致（不含 ordinal/rotated 字段）。
- 已提交预览 ID：`"pv_"` + `sha256(规范化缓存键 JSON)` 的前 32 位小写十六进制（规范化 JSON：对象键按字母序、无多余空白、UTF-8）。草稿预览 ID：`"dpv_"` + `sha256(规范化草稿预览键)` 的前 32 位，草稿键额外包含 `draft_id` 与项索引，并以 `"draft"` 代替 `version_id`。
- 缓存键包含处理器标识与版本，切换处理器或升级版本产生不同缓存条目；缓存条目位于 `derived/`，可随派生层清空重建。相同输入重建得到相同 `preview_id`、清单与 PNG 字节（同一处理器版本）。`previews.read(max_size)` 的缩略图是读取时派生变体，不参与预览清单、`preview_id` 或缓存键计算；其缓存键为 `thumb_<preview_id>_<max_size>`，文件位于 `derived/previews/thumbs/<preview_id>_<max_size>.png`；缩略索引行以 `manifest_json.source_preview_sha256` 绑定完整预览 PNG 摘要，源完整预览重建后旧缩略图失效并重新生成。
- 预览清单/PNG 的授权每次读取都重新校验，不复用缓存绕过权限或生命周期（`purged` 不可读）。已提交帧可从多个 FileRef 读取：`previews.read` 与派生预览按清单中的 `(source_file, source_file_ordinal)` 加载对应文件 Blob；缺失 `source_file_ordinal` 按 0 处理。

### 9.4 导出清单契约（`ExportManifest` v1）

本节定义受控直接导出发布的导出清单格式；方法参数、导出目标校验、处理器布局、任务结果与发布规则见 §8.38–§8.39，另存为新资产见 §8.40。清单是交付内容的确定性描述，不随导出时间、会话、目标绝对路径或任务 ID 变化；这些环境信息保存在库内交付记录与审计中。清单只描述已导出的内容，不构成访问凭证。

```ts
type ExportManifest = {
  schema: "shiori-export-manifest-v1";
  items: ExportManifestItem[];          // 1..n，顺序与导出任务项一致
};

type ExportManifestItem = {
  index: u32;                           // 0 起始，等于 items 数组下标
  source: {
    asset_id: string;
    version_id: string;                 // 不可变版本引用
    version_number: u64;
    asset_class: string;
    default_sequence?: string;          // 与版本摘要一致；无序列时省略
  };
  source_format?: {                     // 阶段 5.1 可选扩展；旧 PNG 清单省略
    format_id: string;
    format_version?: string;
    subtype?: string;
    parser_id: string;
    parser_version: string;
  };
  timed_frames?: {                      // 阶段 5.2A 可选扩展；仅 timed_frames 导出给出
    track_id: string;
    time_base: Rational;
    spec: TimedSamplingSpec;
    plan: TimedSamplingPlan;            // §8.61
    frames: [{
      index: u32;                       // 目标采样序号 0 起始
      frame_key: string;                // 目标槽位键 s00…
      target_time: Rational;            // 目标时刻（毫秒有理数）
      target_time_ms: number;
      source_pts_ticks: i64;            // 实际映射源帧 PTS
      source_pts_time_base: Rational;
      decode_index: u32;
      source_frame_key: string;
      display_size: Size;               // 输出 PNG 画布尺寸（旋转已烘焙）
      pixel_sha256: string;             // 输出帧像素摘要
    }];
  };
  source_files: [{
    role: FileRole;
    ordinal?: u32;                      // 0 时省略，语义同 §9.1
    name: string;
    mime: string;
    blob_sha256: string;
    size_bytes: u64;
    source_width: u32;
    source_height: u32;
    relative_path?: string;             // 阶段 5.1 可选扩展；非 PNG 包给出包内路径，旧 PNG 省略
  }];                                   // 完整版本 FileRef，顺序同版本 file_refs
  frame_map: {
    mode: "single" | "grid" | "explicit" | "files" | "none"; // none 用于非帧资产，仅允许省略其他字段
    grid?: GridSpec;                    // 与 §9.1 相同；仅 grid 存在
    frames: [{
      key: string;
      index: u32;                       // FrameMap 槽位索引，0 起始
      source_file: FileRole;
      source_file_ordinal?: u32;        // 0 时省略
      source_rect: Rect;                // 源文件坐标，旋转前
      display_size: Size;               // 未裁边显示尺寸 U（§9.1）
      empty: boolean;
      rotated?: true;                   // 仅归一化后为 true 时出现
      trim?: Rect;
      source_size?: Size;
      pivot?: Point;
      pixel_sha256: string;             // §9.3 帧画布摘要（空帧为全透明画布）
      fingerprint: string;              // §9.3 指纹，无序列上下文（同 frame 预览）
    }];                                  // 完整 FrameMap，含空槽，按 index 排列
  };
  sequences: [{
    name: string;
    frames: string[];                   // 完整播放帧键顺序，允许重复与空帧
    fps?: number;                       // 与 frame_durations_ms 二选一
    frame_durations_ms?: u32[];
    loop: boolean;
    pivot?: Point;
    playback: [{
      position: u32;                    // 0 起始播放位置
      frame_key: string;
      frame_index: u32;                 // 对应 FrameMap 帧的 index
      empty: boolean;
      time_ms: number;                  // 帧起始毫秒，公式同 §9.3
      duration_ms: number;              // 该帧播放时长；FPS 序列为 1000/fps
      fingerprint: string;              // §9.3 指纹，使用本序列上下文
    }];                                  // 与 frames 一一对应，按 position 排列
  }];                                   // 完整 Sequence 列表，按版本定义顺序
  processor: {
    id: string;                         // 全 PNG 为 shiori-export-frames；非 PNG 源包为 shiori-export-package；timed_frames 为 shiori-export-timed
    version: string;
    params: object;                     // 归一化处理参数；不含凭证与绝对导出目标路径
    tools?: [{ id: string; version: string }]; // 实际使用的外部工具；按 id、version 排序去重
  };
  outputs: [{
    index: u32;                         // 0 起始，输出顺序
    path: string;                       // 相对清单所在目录的 `/` 分隔路径
    mime: string;
    size_bytes: u64;
    sha256: string;                     // 实际导出产物字节的 SHA-256
    source_file?: { role: FileRole; ordinal?: u32 };
    frame_key?: string;                 // 帧派生产物对应的帧键
    sequence?: string;                  // 产物对应特定播放位置时填写
    position?: u32;
  }];
};
```

- **来源与类别**：`source.asset_class` 记录该导出项所绑定版本的实际资产类别（`static_image`/`frame_sequence`/`timed_media`/`document`/`bundle`/`opaque`）；`frames`、`source_files` 与 `timed_frames` 三种模式语义一致，并随历史版本按其自身内容格式确定，不因资产当前版本换类而改变。旧 5.1 文档/压缩包/不透明源包的 `source_files` 清单相应记录 `document`/`bundle`/`opaque`。`source_files` 完整列出该版本的全部 FileRef，顺序与版本 `file_refs` 一致（`primary` 在前，其余按请求顺序），`ordinal` 为 0 时省略；多文件导出按 `source_file` 与 `ordinal` 区分来源文件。`frame_map.frames` 与 `sequences` 完整反映导出时的不可变版本结构，不因导出规格省略空槽、重复帧键或非目标序列；`frame_map.frames[].index` 必须为连续的 `0..n-1`，`key` 唯一，`source_file`/`source_file_ordinal` 必须指向 `source_files` 中的文件。
- **帧几何与摘要**：`source_rect`、`rotated`、`trim`、`source_size`、`pivot`、`empty` 与 §9.1/§9.3 语义一致；`display_size` 为未裁边显示尺寸 `U`（`source_size` 优先，否则按 `rotated` 处理后的 `source_rect` 尺寸）；`pixel_sha256` 按 §9.3 的帧画布规则计算。`frames[].fingerprint` 使用 §9.3 指纹公式且序列字段为 `-`（与 `frame` 预览一致）；`sequences[].playback[].fingerprint` 使用该序列名称、完整播放列表、计时与循环计算（与对应 `contact_sheet`/`filmstrip` 预览的该帧指纹一致）。
- **播放语义**：`sequences[].frames` 为完整播放顺序，包含重复帧和空帧；`fps` 与 `frame_durations_ms` 必须且只能提供其一。`playback` 与 `frames` 一一对应：`position` 为连续 `0..len-1`；FPS 序列 `duration_ms = 1000.0/fps`、`time_ms = position * 1000.0/fps`；逐帧时长序列 `duration_ms = frame_durations_ms[position]`、`time_ms` 为此前位置时长之和。空帧保留在序列中并占用相同时长。
- **处理器与参数**：`processor.id`、`processor.version` 为非空字符串；`params` 为规范化 JSON 对象（对象键按字母序、无多余空白、UTF-8），记录可复现的处理规格且不得包含凭证、绝对导出目标路径或环境路径；处理器调用外部工具时 `tools` 记录实际使用的工具标识与版本。Worker 返回的候选清单、处理器信息和产物必须经 Core 按任务输入与权威版本快照核对后由 Core 确定最终清单；Worker 提供的清单不是权威来源。
- **输出文件**：`outputs` 按 `index` 连续 `0..m-1` 排列，表示实际交付的文件；`path` 相对清单目录，规则同导入 `source`（`/` 分隔、禁止绝对路径/`..`/盘符/NUL，规范化后位于清单目录内），同一清单内所有 `path` 必须唯一。`size_bytes` 与 `sha256` 是该文件实际字节的大小与哈希；直接复制的文件与 `source_files[].blob_sha256` 一致，转换产物记录产物自身哈希。帧派生产物提供 `frame_key`，对应特定序列播放位置时同时提供 `sequence` 与 `position`，且必须引用本项已有的帧/播放位置；`source_file` 表示来源文件（可直接复制或作为帧的来源文件），可与 `frame_key` 同时出现；每个产物最多关联一个来源文件和一个帧播放位置。
- **清单文件、摘要与发布**：清单文件字节必须是上述对象的规范化 JSON（UTF-8、对象键按 UTF-8 字节序升序、无多余空白、无末尾换行；数组保持所列顺序；数字为有限 IEEE-754 值的最短往返十进制表示，整数值不带小数部分），`manifest_sha256 = sha256(清单文件字节)`。清单自身不内嵌 `manifest_sha256`；摘要由导出任务结果和库内交付记录返回。Core 在目标文件系统暂存并逐项核对产物存在性、大小、哈希、路径与来源引用，复核授权、生命周期与版本前提后原子发布；清单在全部产物核验通过后发布（作为完成标记），中断或重试时目标目录不留下部分清单，残留暂存由任务恢复/GC 清理。核对失败不发布，保留可查询失败原因。
- **重新编码与 time 帧（timed_frames）**：`timed_frames` 为阶段 5.2A 追加的可选字段；`frame_map.mode = "none"`、`sequences = []`，`outputs` 按目标采样顺序引用 `frame_key = s00…`，每帧 `path = items/{index:04}/timed/frame-{o:04}.png`，`processor` 为 `shiori-export-timed` v1 且 `tools` 记录实际 `ffmpeg`/`ffprobe` 版本；`frames[].pixel_sha256` 为输出 PNG 解码后 RGBA8 像素摘要，`frames[].display_size` 为输出画布尺寸，`plan` 记录左闭右开采样目标与映射策略。
- **兼容性**：`schema` 必须为 `"shiori-export-manifest-v1"`；消费者可忽略本版本未识别的可选字段，不得删除或改变既有必填字段语义。后续资产类型（如视频片段转序列帧）按设计书 §5.5 以可选字段追加其专有来源信息（如逐帧目标采样时刻与实际源帧时间戳），不改变 v1 既有字段；破坏性格式变化使用新的 `schema` 值（如 `shiori-export-manifest-v2`）。§8.39 的导出方法契约引用本节，覆盖直接导出的清单发布；§8.40 的另存为新资产保留来源版本引用并记录 `asset_derivations` 与 `derived_from` 关系。

成功示例（节选字段均完整；示例按字段可读顺序展示，实际发布清单字节按上述规范化 JSON 规则排序；两个输出按顺序列出；`frames` 仅示意 2 帧）：

```json
{"schema":"shiori-export-manifest-v1","items":[{"index":0,"source":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","version_id":"018f4c2a-0000-7000-8000-000000000002","version_number":1,"asset_class":"frame_sequence","default_sequence":"default"},"source_files":[{"role":"primary","name":"upward_burst.png","mime":"image/png","blob_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","size_bytes":8249,"source_width":128,"source_height":64}],"frame_map":{"mode":"grid","frames":[{"key":"f00","index":0,"source_file":"primary","source_rect":{"x":0,"y":0,"width":64,"height":64},"display_size":{"width":64,"height":64},"empty":false,"pixel_sha256":"3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52","fingerprint":"fp1_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},{"key":"f01","index":1,"source_file":"primary","source_rect":{"x":64,"y":0,"width":64,"height":64},"display_size":{"width":64,"height":64},"empty":false,"pixel_sha256":"3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52","fingerprint":"fp1_1123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}]},"sequences":[{"name":"default","frames":["f00","f01"],"fps":12,"loop":false,"playback":[{"position":0,"frame_key":"f00","frame_index":0,"empty":false,"time_ms":0,"duration_ms":83.33333333333333,"fingerprint":"fp1_2123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},{"position":1,"frame_key":"f01","frame_index":1,"empty":false,"time_ms":83.33333333333333,"duration_ms":83.33333333333333,"fingerprint":"fp1_3123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}]}],"processor":{"id":"shiori-export-frames","version":"1","params":{"format":"png","mode":"frames","selection":{"scope":"sequence","sequence":"default"}}},"outputs":[{"index":0,"path":"items/0000/frames/f00.png","mime":"image/png","size_bytes":1234,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","source_file":{"role":"primary"},"frame_key":"f00","sequence":"default","position":0},{"index":1,"path":"items/0000/frames/f01.png","mime":"image/png","size_bytes":1235,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","source_file":{"role":"primary"},"frame_key":"f01","sequence":"default","position":1}]}]}
```

## 10. 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.54 | 2026-12-31 | 永久导入增强：静态图支持扩展至 JPEG/PSD（合成图像解码与真实 MIME/技术事实），新增 `tpsheet` 图集帧序列解析器与 `pmx` 模型包识别；静态图解码保持 64 MiB 上限，非静态图导入/包源读取上限 512 MiB，单文件上传上限 512 MiB、单会话 256 文件、单包 256 文件；桌面导入向导支持多格式扫描（跳过 `_provenance.json`/`_meta`/README）、模型/图集自动打包并保留包内相对路径、按包原子分批、非静态图省略 `frame_structure` 及任意条目移除；库 schema v23 与 MCP 工具面 21/13/15/21 不变。 |
| v0.53 | 2026-12-30 | 0.4.0 多库工作区与控制层实现与验收收尾（设计书 v0.42、实现与交付计划 v0.40）：§8.71 对齐实际实现——Hub 共享检索入口 `search_workspace_with_provider`/`search_workspace_data_only` 与 `open_data_only_session`、CLI `workspace` 的 `--id`/`--workspace` 别名与退出码（校验 `2`/操作 `1`）、工作区 MCP/桌面默认租户 `default` 说明；Core API 方法、通道、DTO 与库 schema v23 不变，MCP 工具面保持 21/13/15/21。 |
| v0.52 | 2026-12-30 | 应用版本 0.4.0 多库工作区与控制层 Wave 0 基线（设计书 v0.41、实现与交付计划 v0.39）：明确 Core API 方法/通道/DTO 与库 schema v23 不变、无新 Core API 方法，MCP 工具面保持 21/13/15/21（工作区模式只读 13 工具）；新增 §8.71 Hub 状态 schema v2（`HUB_STATE_SCHEMA_VERSION = 2`、`workspaces`、`WorkspaceRecord`、v1 迁移与旧版拒绝、校验/操作/审计/`library_remove` 保护、共享检索函数类型）与 CLI `shiori workspace` 及类型摘要；同步文头设计/实现引用。 |
| v0.51 | 2026-12-26 | 0.3.1 优化迭代（设计书 v0.40、实现与交付计划 v0.37，库 schema 保持 v23，无新方法/工具）：§8.6/§8.17/§9.3 预览缩略图 `max_size`（16–2048、确定性面积平均缩小、不放大、不改变清单/`preview_id`/完整缓存、`preview_thumbnail` 缓存行、草稿仅在内存降采样）与完整缓存命中摘要已记录时不重复写 `derived_outputs`；§8.16/§8.48 `frame_selector = representative` 及回退链、冲突/不允许错误、候选预览显式选择器与捕获帧键规则；§8.14/§8.15/§8.49 `category` 精确过滤（缺失/空白不匹配、类型/ACL 错误）与显式 `category` facet（默认 12 项不变）、`SearchPreviewRequest.max_size`/`PreviewRef.max_size`；§8.14/§8.49 内联预览 `inline_preview_returned`/`inline_preview_omitted` 计数与 `truncated` 联动；§8.14 中文停用词分隔并保留停用词切出单字片段、别名残留单字仍丢弃；§8.11 误用 `tags`/`relations`/`collections` 的可操作补丁提示（保持 `field_not_writable`）；§8.28 `CollectionOperationResult.name` 可选返回规则；§8.6/§8.17 派生对账/快照批量读取与预览缓存读取优化不改变对外语义。 |
| v0.50 | 2026-12-25 | `assets.frame_structure.detect` 规则网格检测改为 Alpha/背景亮度前景投影缝隙与单元格一致性判定；规则网格候选只按整图行列均分（`origin [0,0]`、`gap [0,0]`、`cell` 向下取整，余量为边距），不再生成偏移/间隙候选，支持不透明黑底规则网格；候选置信度综合单元格一致性、缝隙质量与槽位数，空槽由全分辨率前景位图判定；同步设计书 v0.39。 |
| v0.49 | 2026-12-25 | `assets.import.plan` 的 `preview_options` 增加可选 `render_previews`（默认 `true`；`false` 时完成校验与草稿创建但跳过草稿预览渲染，`draft_previews = []`），支持桌面逐条目预演与提交前批次草稿分离；同步设计书 v0.38。 |
| v0.48 | 2026-12-25 | 导入大图与草稿预览预算：源 PNG 总像素上限提高至 67,108,864（单边 8192、文件 64 MiB 不变），源图超限 errors 增加 `source_width`/`source_height`；单帧预览画布上限相应为最大边 8,256、总像素 67,633,152；`assets.import.plan` 的草稿预览超出画布预算时自动尝试可容纳列数或跳过该预览并记录 `draft_preview_skipped` 警告，不使条目失败或阻塞导入；同步设计书 v0.37。 |
| v0.47 | 2026-12-24 | 单帧预览布局预算修正：源像素上限（16,777,216）处的合法 PNG 在加入固定外边距/标签区后仍可预览，单帧预览画布总像素上限明确为 17,301,504（最大边仍为 8192）；多帧上限与源文件上限不变。 |
| v0.46 | 2026-12-24 | 完整版阶段 4.1–7 独立复验修复（设计书 v0.36、实现计划 v0.35，库 schema 保持 v23，无接口新增）：澄清候选隐藏项在解析/写回/相似检索中统一 `not_found` 且不泄露版本/修订；`library failover` 对库目录不可见无论是否取得 shutdown 确认均拒绝 `write_ownership_unverified` 且不修改注册；Live2D moc3 改为公共 magic/版本（1–4）/64 字节头部校验；说明检索服务复核针对返回项范围/自洽性而不重算完整匹配集。 |
| v0.45 | 2026-12-24 | 阶段 7 文档签收与版本引用对齐（设计书 v0.35、实现与交付计划 v0.34；库 schema 保持 v23，无新接口语义）：更新文头状态为阶段 7 历史库升级/联合验收与完整版本地验收完成，保持“当前契约定为 23”与 MCP 工具面 21/13/15/21 不变；阶段 7 历史库升级与联合流程测试仅使用既有 API/存储语义，未修改本契约方法、DTO 或错误码。 |
| v0.44 | 2026-12-24 | 阶段 6.3 实时协作 Core/API 与契约（设计书 v0.35、实现计划 v0.33，库 schema v23）：§1.3 增加 v23 迁移与备份校验/恢复说明；§4 增加 `events.watch`、`assets.merge_metadata`、`assets.merge_frame_structure` 与仅 admin 的 `admin.conflict_decisions.list`；§8.1 schema 23；§6.2 乐观并发补充基线/合并前置校验；§8.7 事件操作人/差异/决定过滤与 `stream_epoch`，新增 `events.watch` 长轮询、超时/关闭/会话撤销/访问代次返回语义；§8.11/§8.33 指向合并命令；§8.42 v23 决定表/列/行校验与恢复保留、事件流代次递增；新增 §8.69 `assets.merge_metadata`/`assets.merge_frame_structure` 参数、状态、冲突选择、人工值校验、字段策略/人工值保护/ACL、`dry_run`/幂等、决定记录/审计/事件语义与 DTO/错误，§8.70 `admin.conflict_decisions.list` 游标分页与视图；同步 MCP 文头引用（工具面保持 21/13/15/21）。 |
| v0.43 | 2026-12-24 | 阶段 6.2B 独立只读检索服务审查修复（设计书 v0.34、实现计划 v0.32，库 schema 保持 v22 无迁移）：§8.68 快照 schema v2（`ocr_content` 分段、写前文档/字节上限）、逐候选 `fields_mask`/带因子 `query_units`/`literal_filename` 排序与进程内一致评分、请求级总 deadline/写超时/`timeout`/槽位回收、解析归一化缓存与加载前后指纹闭环、Core 快照摘要/代次缓存与离线跳过重建、响应 `matched_terms`/计数/截断严格校验、截断/复核不一致/非环回开关复核降级与新增稳定原因、`--shutdown-on-stdin-eof` 优雅关闭、快照摘要 `shiori-search` 打包；同步 MCP 文头引用。 |
| v0.42 | 2026-12-24 | 阶段 6.2A 审查修复（设计书 v0.33、实现计划 v0.31，库 schema 保持 v22 无迁移）：§2.1 补充 TCP 连接上限/空闲与写超时/优雅关闭语义与可选覆盖环境变量；§3/§8.4 禁止 TCP data 通道匿名 `session.open`（`tcp_bootstrap_disabled`），要求 admin 签发会话；§4 增加 `admin.tenant.ensure`；§8.66 增加原子租户绑定/幂等/`tenant_mismatch` 语义；§8.67 增加 Hub 跨租户全局重复拒绝与状态锁复检、每次操作复核 Core 租户/实例身份、`library add` 数据通道实例校验、令牌文件绝对化与 `admin_token_*` 字段统一（兼容旧 `admin_auth_*`）、failover 写权释放证明（`write_ownership_unverified`、拒绝超时/目录缺失/锁未释放、仅接受明确拒绝连接）、transfer 配额锁内复检与缺失大小重算、`core restart/upgrade` 保留非环回监听开关；同步 MCP 文头引用。 |
| v0.41 | 2026-12-24 | 阶段 6.2B 独立只读检索服务 Core/API/契约（设计书 v0.32、实现计划 v0.31，库 schema 保持 v22 无迁移）：§4 增加仅 admin 的 `admin.search_service.get`/`set`/`sync`；新增 §8.68 配置/状态/幂等/审计与 `search_service.changed` 事件、`<library>/derived/search_service/snapshot.json` schema v1 快照格式与私有原子写、`shiori-search` 仅环回只读服务协议（候选精确范围/代次校验/归一化评分/确定排序/限额/超时/并发/稳定错误）、`assets.search` 自动快照同步与 stale 重试一次、响应库标识/代次/候选范围/当前版本/ACL 复核、不可用/超时/坏协议降级 notes 与可选 `retrieval.search_service` 字段、备份恢复/索引重建按需重建；§8.14 同步检索整合与 `RetrievalInfo.search_service`；同步 MCP 文头引用 v0.33（工具面保持 21/13/15/21）。 |
| v0.40 | 2026-12-24 | 阶段 6.2A 远程部署、多租户归属与主机接管 Core/API/契约（设计书 v0.31、实现计划 v0.30，库 schema 保持 v22 无迁移）：§2 增加可选环回 TCP 监听 `--data-listen`/`--admin-listen`、运行时 `data.tcp`/`admin.tcp` 私有描述符、非环回 `SHIORI_ALLOW_REMOTE_BIND=1` 显式开关与 TLS 代理/SSH 隧道边界、`shiori-api` TCP 客户端/描述符读取；§4 增加 `admin.tenant.get`/`admin.tenant.set`/`admin.tenant.stats`；§8.3 `AdminServerInfo` 增加可选 `tenant_id?`/`data_listen?`/`admin_listen?`；新增 §8.66 租户归属语义（校验、幂等、审计/事件 `tenant.changed`、备份/恢复保留与序号连续、无 schema 变更）与 §8.67 Hub 租户/配额/远程传输/令牌保密/`library failover` 契约摘要；同步 MCP 文头引用 v0.33（工具面保持 21/13/15/21）。 |
| v0.39 | 2026-12-24 | 阶段 6.1 多库协调与跨库移动 Core/API/契约：库 schema v22 新增 `transfer_receipts`（方向/状态/摘要/详情行校验，备份 v22 校验并保留回执，恢复不清空）；新增仅 admin 的 `admin.transfer.preflight`/`export`/`import`/`finalize`/`status`（自包含包 `transfer.json` schema 1 + `blobs/<sha256>`、`package_digest` 公式、路径安全与原子发布、清单/版本/帧结构/权利校验与防篡改、幂等重放/异参冲突/`asset_id_exists`/`placement_conflict`/`placement_override`/`source_changed`、目标先接收后源移入回收站并保留版本可恢复、两端事件与审计）；§4 能力矩阵与 §8.42 备份 v22 检查/恢复保留同步；新增 §8.65 及协调器/CLI 摘要；适配验收补充 export 回执 detail 记录 `exported_at`，缺包按回执重建时保留原 `exported_at` 与 `package_digest`；同步设计书 v0.29、实现计划 v0.29 与 MCP 文头引用（工具面保持 21/13/15/21）。审查修复同步（文头版本暂与 MCP 引用对齐）：export 预存包须与当前源契约完整比较（排除 `exported_at`/`package_digest`，差异 `conflict`/`source_changed` 附 `details.changes`），损坏/缺清单统一 `conflict`/`package_dir_conflict`（`existing_reason`/`existing_message`），失败清理本次新建包并保留既有合法包；`package_dir` 逐段校验父链可移植性与符号链接；import 增加 `conflict`/`version_id_conflict` 并保持 FileRef 原始 position；v22 回执 `created_at`/`updated_at` 校验 RFC3339；协调器摘要同步状态锁/备份恢复、data 会话库 ID 核对、检索 preview/result_level 透传、计划包路径预检、源可见性复核、resume 仅恢复已提交计划及两端回执校验；同步设计书 v0.30。 |
| v0.38 | 2026-12-24 | 阶段 5.3 审查修复契约澄清：模型依赖仅接受规范化精确包内路径或描述文件父目录拼接（禁止 basename 兜底）；GLB JSON/MTL/atlas 8 MiB 文本预算、聚合贴图像素预算 16,777,216（`model_texture_pixels`）与聚合纹理源字节 64 MiB（`model_texture_bytes`）、聚合索引值 1,500,000 截断，缺失/无效贴图不声称 fallback；Spine 父级环与 atlas region 越界警告；渲染器禁用 fallback 仍校验 `unknown_selector_value`、`previews.read` 主渲染清单重建返回 `renderer_unavailable`、派生暂停拒绝写模型预览缓存；`content.preview` 仅降级显式 `render_failed`/`unsupported_type` 并更新 `preview_state=failed`；`previews.get` 模型能力应用动态渲染器状态；纹理单元文本含相对路径、缺失贴图保留声明路径；恢复后协调器与 `assets.search`/`facets.list` 锁外修复缺失内容；同步设计书 v0.28。 |
| v0.37 | 2026-12-24 | 阶段 5.3 模型与骨骼动画 Core/API/契约：库 schema v21（仅更新 `asset_classes.model` 支持状态，备份 v21 model 类别校验、恢复清空派生与懒重建）；`server.info`/`session.capabilities` 支持类别加入 `model`，`content.formats` 登记 glTF/GLB、OBJ、Spine 3.8/4.x、Live2D model3 与独立二进制包报告格式及渲染器注册；模型文件包解析/依赖闭合/预算、`model_*`/`spine_*`/`live2d_*` 单元与定位符；新增 `previews.model`、`ModelPreviewSelector`/`PreviewModelMeta`/`ModelRenderState`/`ContentModelSummary`/`ContentModelPreview` 与 `PreviewManifest.model`，`content.preview` 增加 `kind="model"`/`selector`/`model`、`content.inspect` 增加 `model` 摘要与能力降级、`previews.get`/`previews.read` 指向与重建模型预览；§8.14/§8.15 增加 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group` 过滤与显式 facet（默认 12 facet 不变）；§8.39 模型包源文件导出与复验；§8.32 模型检测 `unsupported_type` 指向 `content.preview`；同步设计书 v0.27、实现计划 v0.28 与 MCP 文头引用（工具面保持 21/13/15/21）。 |
| v0.36 | 2026-12-24 | 阶段 5.2B 时间媒体检索、字幕、转写与试听：库 schema v20（分析实体 CHECK 加入 `transcription` 与默认手动策略、新增 `media_index_state`、备份 v20 校验/恢复清空）；新增 `content.audition` 与 `admin.media_index.submit`；新增 `transcription` 任务/响应校验/30 秒音频分块与内容单元；`media_index` 任务/检查点/取消/重启续跑/工具缺失降级与侧载/内嵌字幕、故事板帧/OCR/视觉采样、波形；`assets.search` 增加 `timed_match`/`timed_matches` 与带时间字段的 `content_locations`，`assets.find_similar` 支持时间参考与媒体帧命中/版本隔离；`content.inspect`/`content.preview`/`content.units`/定位符与 ACL 扩展；同步设计书 v0.25、实现计划 v0.27 与 MCP 文头引用（工具面不变）。审查修复同步：`media_index` 强制重跑/活跃任务复用/检查点事务清理/终态 `done` 与取消边界、关键帧优先故事板采样、媒体帧重建；时间媒体分析/向量/OCR 以 `(track_id, frame_key)` 隔离并在检索/相似检索/帧级结果中返回轨道与时间定位；内容单元局部确定性排序与稳定 ID；`content.preview` 时间线按 `unit_id`/`time_ms` 过滤；`content.audition` 与预览/媒体缓存命中的 `derived_outputs` 补齐；`admin.analysis.capabilities`/`switch.*`/`index.status` 统一为五类任务（仅 `text_embedding`/`visual_embedding` 可切换、`transcription` 无向量空间）；§8.50 `media_index` 发布输出、§8.59 `ContentUnitView` 时间字段、§8.60 定位符直接含可选 `relative_path`、§8.43 重建清理媒体派生与缓存、§7.6 GC 覆盖媒体缓存；同步设计书 v0.26。 |
| v0.35 | 2026-12-23 | 阶段 5.2A 时间媒体与采样交付 Core/API 契约：库 schema 升级至 v19（`timed_tracks`/`media_frames`/`media_checkpoints`、`content_units` 时间列、`timed_media` 支持状态，备份校验/恢复清空懒重建）；`timed_media` 容器格式注册、受控 `ffprobe`/`ffmpeg` 探测与版本缓存、`tool_missing`/损坏/纯音频降级；§8.59 `content.inspect` 轨道与 `content.preview` `timed_timeline`；§8.61 共享 `TimedSamplingSpec`/`TimedSamplingPlan` 有理数左闭右开目标生成与显示区间帧映射、显示几何/SAR/旋转规则、`previews.timed` 定时帧条/联络表与缓存重读；§8.16/§8.17 `previews.get` 指向 `previews.timed` 与 timed 清单缓存重建；§8.39 `assets.export` `timed_frames` 模式、`shiori-export-timed` v1、`items/{index:04}/timed/frame-{o:04}.png` 与 §9.4 清单可选 `timed_frames`；§8.40 `assets.save_as` `scope = "timed"`、序列帧新资产/默认 24fps 或显式 timing、`shiori-save-as-timed` 与交付清单重抽核对；§8.42 v19 备份/恢复语义；同步设计书 v0.24 与实现计划 v0.26；`content.audition`/转写/字幕/OCR/向量检索留待 5.2B。 |
| v0.34 | 2026-12-23 | 阶段 5.1 格式适配 Core/API 契约：库 schema 升级至 v18（`asset_classes` 注册表及 `assets` 外键重建、`version_file_refs.relative_path`、`content_profiles`/`content_units`、`search_documents.content_json`，外键重建/校验/备份恢复语义，迁移 v17→v18）；`AssetClass` 扩展 document/timed_media/model/bundle/opaque、`FrameStructureMode::none`、文件角色扩展与 `relative_path`；`server.info` schema 18 与支持类别；§4 增加 `content.formats/inspect/units/read_unit/preview`；§8.8/8.9/8.12/8.32 非 PNG 文件包导入/提交/替换/检测与逐项错误/能力信息；§8.14/8.15/§8.60 `format_id`/`format_subtype` 过滤与 facet、`content_locations` 与 `content` 命中理由、非帧帧事实未知排除、ACL 内容可见性；§8.16 非帧 `previews.get` `unsupported_type` + capability；§8.39/§8.40/§9.4 源包导出 `shiori-export-package` v1、清单可选 `source_format`/`relative_path` 与 `frame_map.mode = "none"`、非帧另存拒绝；§8.42/§8.43 v18 备份校验、恢复清空内容派生懒重建与索引重建内容修复；§9.1 `mode = "none"`；新增 §8.59 内容查询 DTO/状态/错误/示例与 §8.60 定位符规范；同步设计书 v0.23 与实现计划 v0.25。 |
| v0.33 | 2026-12-23 | 阶段 4.3 权利事实与独立读取访问控制：库 schema 升级至 v17（`asset_rights`、`asset_rights_history`、`access_rules`、`settings.access_generation`，既有资产迁移种入未知权利与种子历史）；新增 `assets.rights.get`、`admin.rights.get`/`revise`/`backfill`/`revert`、`admin.access.rule.get`/`list`/`set`/`delete` 及能力矩阵/事件/审计/幂等代次语义；§8.14 `SearchFilters` 增加 `rights_status`/`rights_review_status`/`rights_license_scope`/`rights_responsible_party`/`rights_missing_fields` 与访问过滤/游标代次语义；§8.15 增加显式权利 facet 与访问计数约束；§8.42 增加 v17 备份校验与恢复保留权利/规则；新增 §8.56–§8.58（字段/未知/状态派生、修订/补录/回退、规则模型与全路径落地）；同步设计书 v0.22、实现计划 v0.24 与 MCP 文档引用（MCP 工具面留待适配）。 |
| v0.32 | 2026-12-23 | 阶段 4.2 模型切换与索引代次：库 schema 升级至 v16（`analysis_providers` 增加 `deployment`/`local_capabilities_json`/`shared_image_text_space`，`analysis_units` 增加 `provider_pinned`，`analysis_usage`/`analysis_outbound_log` 增加 `external`，重建分析唯一索引纳入提供方身份与固定标记，新增 `analysis_index_heads`）；`admin.analysis.provider.set/list` 增加部署局部性与共享图文空间能力/校验，身份变化同步活跃索引头并递增代次/事件；`analysis_units` 固定目标调度、取消/恢复/`retry_failed`、`provider_changed` 隔离与旧空间保留；§7.6 增加确定性 `space_id`、索引头解析/降级、本地任务免外调授权与外部/本地用量标记、查询摘要含空间/代次；§8.14 `RetrievalCoverage` 增加可选 `text_head_generation?`/`visual_head_generation?`/`text_space_id?`/`visual_space_id?`；§8.20 查询向量/多模态重排使用活跃索引头身份并记录 `space_id`/`head_generation`；§8.22 固定单元与切换批次隔离、`retry_failed` 含取消跳过单元；§8.23 `admin.analysis.usage` 增加外部/本地汇总、按提供方汇总与条目 `external`；新增 §8.51 `admin.analysis.capabilities`、§8.52 `admin.analysis.switch.preview/submit`、§8.53 `admin.analysis.switch.activate/rollback`、§8.54 `admin.analysis.index.status`、§8.55 `admin.analysis.index.compare`（冻结样本指标/差值/计费/审计/不切换索引头）；同步设计书 v0.21 与实现计划 v0.23；MCP 工具面不变（文档引用同步）。 |
| v0.31 | 2026-12-23 | 阶段 4.1 连续选材与任务控制：库 schema 升级至 v15（`candidate_sets`、`candidate_items`、`job_history`，`jobs` 增加 `cancel_requested_at`/`cancel_reason`）；能力矩阵与 §4 增加 `session.capabilities`、`candidates.create/get/update/delete/list/preview/update_metadata`、`assets.find_similar`、`jobs.cancel`；新增 §8.46 会话能力查询、§8.47 会话候选集（限额/有效期/捕获/解析状态/隔离/幂等）、§8.48 候选集预览与按捕获版本/修订写回（复用字段策略、审批、人工值保护与修订校验）、§8.49 参考帧相似检索（视觉索引复用、前置过滤、同源/近似副本、编号预览与绑定游标）、§8.50 任务取消与只追加任务历史（排队/执行中/终态语义、分析任务协作取消与在途结算、可见性与所有权）；§8.19 `JobView` 增加 `cancel_requested_at?`/`cancel_reason?`/`history[]`，`SearchCard` 增加 `similar_reference?`，`HitReasonKind` 增加 `similar`；§1 schema 契约/实现更新为 15 并补充 v15 迁移说明；同步设计书 v0.20 与实现计划 v0.22。 |
| v0.30 | 2026-12-22 | 导出改为只读直接交付：`assets.export` 最低档位降为 `read_only`，请求以必填绝对 `target_dir`（可选 `relative_dir`）取代输出根选择，目标须位于库与运行时目录之外并通过路径安全校验；移除 `admin.output_root.*`、`SessionScope.output_root_ids`、输出范围审批动作与相关事件；`ExportSubmitResult`/`ExportJobResult`/`DeliverySummary` 使用 `target_path`；`deliveries.list` 移除 `root_id` 过滤；schema 仍为 v14，旧输出根表与交付旧列作为历史兼容保留但无 API/授权语义。 |
| v0.29 | 2026-12-22 | 同步设计书 v0.18 与实现计划 v0.20（MCP 适配器库目录优先启动与自动拉起/复用 Core）；Core API 方法、字段、错误语义与库 schema v14 均无变化。 |
| v0.28 | 2026-12-22 | 0.2.0 桌面 UX 第一批：`admin.upload_session.create` 的 `session_id` 变为可选/可空（省略或 `null` 创建 admin 所有、不绑定数据会话的上传会话，供 admin 通道导入/检测/替换使用；data 通道仍只能使用绑定自身会话的上传会话，admin 可使用任意会话；`UploadSessionInfo.session_id` 绑定会话时为字符串、admin 所有时省略，无数据库迁移）；新增只读管理方法 `admin.trash.list`（§8.45：仅 `trashed` 资产、按 `purge_after`/`asset_id` 排序、绑定 `limit` 的签名游标分页与 `total`）；data 会话成功鉴权后节流更新 `sessions.last_used_at`（约每会话每 60 秒最多一次，不写审计/事件，admin 通道不更新）。库 schema 保持 v14；15 个 MCP 工具与档位 6/8/15 不变。 |
| v0.27 | 2026-12-21 | 会话自助与无限制有效期：新增 data 通道免 token 方法 `session.open`（任意主体/适配器默认只读、当前库、配额不限、无限制有效期，返回一次性 token，审计 `session.open`）；`ttl_seconds = 0` 表示无限制，`SessionInfo` 增加可选 `never_expires`（`expires_at` 为哨兵 `9999-12-31T23:59:59Z`）；`admin.session.refresh` 支持把有效期设为无限制且不缩短既有期限；MCP 适配器无令牌时自动打开只读会话并缓存。库 schema 仍为 v14，无数据库迁移。 |
| v0.26 | 2026-12-20 | §7.5 增加导出测试钩子 `SHIORI_TEST_EXPORT_PROCESSOR_STEP_MS`（仅调试测试门控，用于确定性验证处理器时限跨重试预算）；接口字段、协议与 schema 无变化（仍为 v14）。 |
| v0.25 | 2026-12-20 | Windows 命名管道端点增加实例唯一后缀（`\\.\pipe\shiori-<library_id>-<channel>-<instance>`），避免同一 `library_id` 的多个 Core 实例（例如备份恢复出的新库与原库并行运行）在不同运行时目录下管道名冲突；客户端仍从运行时目录描述文件读取实际管道名。接口字段、协议与 schema 无变化（仍为 v14）。 |
| v0.24 | 2026-12-20 | 导出处理器执行时限与复验修复：§8.39 增加内置导出处理器单任务 300 秒执行时限（按任务累计处理器耗时并在重试间保留）、超时条目错误（`processor_timeout`）与任务/交付失败原因 `processor_timeout`，暂存核对汇总全部异常项并在失败结果中逐项回填；§7.5 补充导出测试延迟/时限开关。接口字段与 schema 无变化（仍为 v14）。 |
| v0.23 | 2026-12-20 | 复核缺陷修复与语义澄清（schema 仍为 v14，无迁移）：§8.11/§8.25 明确携带 `approval_id` 的元数据写请求多项返回 `invalid_request`（`field = "items"`，`reason = "single_item_required"`）；§8.38/§8.39 明确 `relative_dir` 保留前缀与 Windows 设备名/尾随空格点为 ASCII 大小写不敏感拒绝及超限帧字段定位；§8.42 补充备份/恢复路径可移植校验、暂存标记文件+进程锁清理语义、崩溃后待记账发布恢复与预先存在目标区分、verify 缺失核心表判无效；§8.43 定义 `--wait` 的派生相关任务范围。 |
| v0.22 | 2026-12-19 | 同步实现状态并修正备份恢复错误明细：阶段 3.2/3.3 已实现（库 schema v14、15 个 MCP 工具、MCP 回环 HTTP、CLI 运维入口与发布脚本），同步引用实现计划 v0.16；§8.42 明确 `admin.backup.restore` 的 `backup_invalid`（`issues` 问题码数组与 `issue_details` 对象数组，路径不可读/非目录为空数组，复制阶段竞态为 `BackupIssue[]`）、`backup_inconsistent`（`issue` 稳定原因与可选 `detail`）及 `warnings` 稳定文本；补充备份 CLI 兼容别名（`--dest`、`--from`、`--to`、`--expected-sha256`）、审批与索引重建 CLI 的 `--idempotency-key`/`--timeout-seconds` 参数说明。接口语义与 schema 无变化。 |
| v0.21 | 2026-12-19 | 阶段 3.2 交付与运维、阶段 3.3 单机发布契约：schema v14 新增 `output_roots`、`session_output_roots`、`export_deliveries`、`export_delivery_items`、`asset_derivations`、`approvals` 与 `settings.approval_policy`；`SessionScope` 增加可选 `output_root_ids` 与 `admin.session.issue` 初始授权（§8.4）；新增 §8.38 输出根与 `relative_dir` 安全规则；§8.39 `assets.export`（全有或全无原子发布、处理器 `shiori-export-frames` v1、清单核对/规范化参数/输出布局、交付记录 `deliveries.list/get`、崩溃恢复、GC 暂存清理）；§8.40 `assets.save_as`（选择/时序、多文件帧包与来源关系、`asset_derivations`、AssetView `derivation`）；§8.41 人工审批（策略、`approval.request`、`admin.approval.*`、动作/摘要/状态机、拒绝集成与绑定重试、各方法可选 `approval_id`、§8.11/§8.13/§8.25 更新）；§8.42 备份与恢复（`admin.backup.create/verify/restore`、`shiori-backup-manifest-v1`、快照保护、恢复后撤销会话/清派生/重建）；§8.43 `admin.maintenance.rebuild_index`；§8.44 `admin.jobs.diagnose`；§8.6 GC 结果增加可选 `removed_export_staging` 与备份/导出保护；§8.7 新增事件类型；§8.19 `jobs.get` 增加 `export_assets`/`save_as` 任务类型；§9.4 示例与 §8.39 布局/参数对齐；同步 `library_schema_version = 14` 与 CLI 入口说明。 |
| v0.20 | 2026-12-19 | 验收缺陷修复：schema v13 增加 `tag_promotion_tags` 逐标签晋升归属（迁移回填、显式重写接管、同版本多批独立回滚、换版移除全部旧版本晋升标签并正确退役记录/审计/事件）；换版同时清除基于旧版本的 AI 描述性字段并写新修订（`policy = "version_invalidate"`，人工/管理员/导入字段保留，搜索/覆盖率/缺失判断使用失效后的权威值）；批量 `dry_run` 按顺序在事务内虚拟状态模拟前项效果并整体回滚（位置占用、生命周期、元数据修订、集合成员等预演与正式提交一致）；`assets.import.plan` 草稿保留预检失败项，`assets.import.commit` 任务结果按原索引列出全部清单项、失败计数与任务状态如实反映预检失败；更新 §1、§6.3、§7.1、§8.8–§8.13、§8.25、§8.29、§8.33–§8.35。 |
| v0.19 | 2026-12-19 | 阶段 3.1 内容与生命周期：schema v12（受控上传会话 `upload_sessions`/`upload_files`、`assets.trashed_at_epoch`、草稿来源 `root`/`upload`、`settings.trash_retention_seconds`）。新增 `assets.frame_structure.detect`（同级图集描述优先 + 透明投影/间隙/周期性候选 + single 回退）、`assets.set_frame_structure`（预演 diff 与新版本 `structure_update`）、`assets.move`（批量位置更新、命名/路径冲突、并发 `expected_placement`、位置事件）、`assets.restore_version`（历史版本恢复为新 `restore` 版本）与 `admin.upload_session.*`（绑定会话/目标的一次性分块上传、封存、取消与清理）；`admin.retention.get/set/purge`（保留期限调整重算与管理员提前清除/审计）；`assets.import.plan` 支持 `upload_id`、`placement`、预览底色/列数并把上传草稿绑定来源；`assets.import.commit` 消耗上传会话；`assets.replace_content` 支持 `upload_id` 与 `reuse_frame_structure` 逐帧校验；`assets.restore` 支持恢复位置冲突检查与可选 `placement`，`assets.trash`/`restore` 区分已清除条目并安排派生刷新；`asset.moved` 事件。 |
| v0.18 | 2026-12-19 | 阶段 2 元数据写工具：schema v11（集合与成员、字段策略、资产关系、标签晋升记录、晋升策略设置）。`assets.update_metadata` 增加仅补缺失模式 `fill_missing`、显式整体原子 `atomic`、字段策略（`out_of_scope`/`field_restricted`）、AI 主体的人工值保护（`conflict`/`human_value_protected`）、标签归一化、资产关系 `relations_add/remove`、字段来源复核状态与 `skipped_fields`。新增 `assets.revert_metadata`、`assets.review_metadata`、`collections.list`、`collections.update`（成员变化推进资产元数据修订）、`admin.field_policy.*`、`admin.tag_promotion.*`（自动晋升、换版失效与按批回滚）、`admin.controlled_terms.*`、`admin.audit.read` 与 `jobs.list`。`assets.get` 增加 `include_suggestions` 并返回 `relations`/`collections`；`assets.search` 增加 `collection_ids`、`series` 过滤与缺失字段键集翻页，卡片携带 `series`/`relations`；`facets.list` 增加 `series`、`collection` 与 `completeness`；分析批次与 `analysis.coverage` 支持按集合限定范围，覆盖率增加 `authoritative_tags`；新增 5 种事件类型。 |
| v0.17 | 2026-12-19 | 增加完整主文件名优先的本地词法查找。检索返回前复核会话及目录，按播放顺序对齐帧卡编号、阶段和方向，按段解析模型编号，按序列和帧限定 OCR 证据，视觉候选合并近似副本并严格执行资产级 Top-K。增加可选的读时多模态重排能力和按资产类型预演、提交分析批次。合并批次时复核实际范围及工作单元。 |
| v0.16 | 2026-12-18 | 提前固定阶段 3.2 导出清单契约（§9.4 `ExportManifest` v1）：版本化 `schema`、批量 `items[]`、来源资产/版本引用、完整 `source_files`（`role`/`ordinal`/哈希/尺寸与顺序）、规范化 FrameMap（源矩形、裁边、旋转、逻辑尺寸、pivot、空帧、`pixel_sha256`、无序列上下文指纹）、Sequence 播放顺序/重复帧/空帧/FPS 或逐帧时长/`playback` 起始时间与序列上下文指纹、处理器及版本/参数/实际外部工具版本、输出文件顺序/相对路径/大小/产物哈希及其来源引用；规定规范化 JSON 字节与 `manifest_sha256`、Core 核验后先发布产物再以清单作为完成标记的原子发布流程、交付记录与清单的职责分离、v1 兼容扩展规则。阶段 3.2 实现导出方法时引用本节。 |
| v0.15 | 2026-12-18 | 阶段 1.3b 长序列语义分析修复：`semantic_analysis` 增加预览布局/像素/64 项/响应上限约束的确定性分段计划（代表帧优先段 + 顺序补足段，分段键 `seg:{index:04}`，单段保持原资产级协议），每段为独立工作单元按实际 provider 调用计费/并发/预算/审计/出域日志并支持代表帧优先调度、重启/预算恢复/重试补充分段复用；provider 输入新增 `segment:{index,count,kind,frame_indices,total_frames}`，`frames_seen` 校验为非空、≤64、无重复、无控制字符且属于本请求 manifest 的子集，非法响应 `provider_invalid_schema`；派生结果记录 `frames_seen` 与目标序列 `coverage_intervals`，多段结果确定性聚合供检索/文本向量使用并保留来源身份；`analysis.coverage` 增加 `semantic_partial_sequences` 并修正语义任务仅在全部分段/目标帧完成时计完整覆盖；`RetrievalCoverage` 增加 `semantic_partial` 与部分覆盖检索说明；schema 无变化，仍为 v10；CLI 文本输出与契约示例/测试同步。 |
| v0.14 | 2026-12-18 | 阶段 1.3d 画面文字 OCR：新增 `ocr` 任务种类、provider 能力、默认禁用 manual 策略、按适用帧的 OCR 工作单元与输入摘要、严格校验的帧图像请求与区域/置信度/`frames_seen` 响应协议；OCR 结果按帧写入 `analysis_results` 并保留帧键与区域坐标；词法索引新增 `search_documents.ocr_json` 与可定位 OCR 命中理由 `ocr:<frame_key>@<x>,<y>,<width>,<height>`；`text_embedding` 输入与摘要包含带定位 OCR 区域并在 OCR 结果成功/变化后触发文本向量更新，视觉向量不受影响；`analysis.coverage` 增加 `ocr` 任务统计与 `ocr_partial_sequences`；schema v10 扩展分析表 CHECK 约束、补入默认 OCR 策略并增加 `search_documents.ocr_json`；CLI、契约示例与迁移测试同步。 |
| v0.13 | 2026-12-18 | 阶段 1.3b 可靠性修订：新增 `admin.maintenance.pause_index`/`resume_index` 与 `IndexMaintenanceResult`（`index_paused` 持久化设置，缺省 false，无需 schema 迁移），将索引/outbox 消费暂停与完整派生/分析派发暂停解耦（`server.info.derived_paused` 仍为完整暂停；`search.processing.derived_paused` 反映派生消费暂停合并状态）；排队单元时间窗改为按当前策略 `trigger` 判定并在 `policy.set` 立即重算既有 `queued` 单元（`auto`/`manual`/`scheduled` 切换不再永久 `outside_schedule` 或绕过时间窗，`manual` 批次在 `scheduled` 策略下同样等待窗口）；`analysis_units.trigger` 仅记录入队来源；启动分析恢复提前到接受请求前同步完成；provider HTTP 解析增加整数溢出/越界/截断防护并保持 `provider_unreachable`/`provider_response_too_large` 稳定错误，读时 `query_embedding` 增加 panic 降级防护；CLI 文本输出使用 snake_case 稳定枚举名并展示策略时间窗与用量失败原因。 |
| v0.12 | 2026-12-18 | 阶段 1.3c 定稿修订：明确字符串枚举扩展兼容策略（未知 `HitReasonKind`/`RetrievalMode`/`TaskKind` 反序列化为 `unknown`，文本输出 snake_case，请求枚举仍严格校验）；单字中文查询保留并在单字/软意图查询中用软意图生成候选，非空无检索词/软意图查询返回空结果而不退化为全量结构化查询；游标在快照/查询向量调用前校验；帧级视觉路径严格限制在路线 Top-K，帧级结果排除已确认空帧；维度不匹配说明在所有情况下保持诚实；`search_documents` 新鲜度核对别名与规范语义 JSON、检测漂移并重建，schema v9 迁移标记重建；旧库 v1/缺失 manifest 的 `version_stats` 由后台协调器按处理器版本 2 回填；评估集 14 条与指标/调用数断言及报告一致。 |
| v0.11 | 2026-12-17 | 阶段 1.3c 混合检索：`SearchParams.result_level` 与帧级 `SearchCard` 扩展字段；`SearchInterpretation` 增加 `parsed_constraints`/`soft_intents`/`alias_matches`/`frame_stage`/`frame_direction`；确定性中英文约束解析与受控别名扩展；`HitReasonKind` 增加 `derived`/`text_vector`/`visual_vector`/`rerank`；`RetrievalCoverage` 增加 `semantic_indexed`/`derived_features_indexed`；语义建议以较低权重可检索且过期忽略；文本/视觉向量路径与维度/摘要/provider 校验；加权 RRF 融合与确定性重排证据公式；帧级结果分组、相邻帧折叠与游标绑定；确定性派生特征写入 `derived.version_stats` 处理器版本 2 与 `manifest_json`；读时 `query_embedding` 提供方协议、授权/预算/并发/用量/出域日志/审计与失败降级；schema v9 `search_documents.semantic_json` 与受控别名扩展；`admin.analysis.usage` 支持 `query_embedding` 条目；评估夹具与报告约定。 |
| v0.10 | 2026-12-17 | 阶段 1.3b 独立评审修订：`semantic_analysis` 输入补充 `input_digest`，视觉输入补齐 `input_digest` 且三者与 `unit.input_digest` 一致；语义响应移除未文档化的 `description` 16384 上限，`frames_seen` 上限 64，`stages` 校验为非空对象数组；明确稳定错误/等待原因集合与 `provider_id` 1–128 非空白字符规则；provider 相同参数重复设置幂等（不改 `updated_at`、不追加审计），审计含 `endpoint` 且不含 secret；`batch.submit` 覆盖活跃任务路径记录幂等结果，`retry_failed` 匹配确定性；`analysis_units` 规范化活跃目标/排队作用域合并与唯一索引；调度器仅在时间窗内扫描预定积压、失败/未知同输入不自动循环、输入/provider 变化入队新单元、派发前复核 provider 配置与预算/并发、并发名额跨本地日全局计数、请求总时限与慢速滴流超时、等待项 job item 非终态保持 pending 并同步、晚到结果按当前生效 provider 校验、文本摘要竞态不调用/不写错键、spawn 失败回退与 worker 异常结算；schema v8 去重既有重复活跃分析单元并建立唯一索引；补充分析测试钩子说明。 |
| v0.9 | 2026-12-17 | 阶段 1.3a 修订与阶段 1.3b 同步：`files[]` 除 `primary` 外角色可重复，按请求顺序分配 0 起始 `ordinal`；`FileRefView` 增加 `ordinal`（0 时省略），`FrameSpec`/`FrameView`/`PreviewFrame` 增加可选 `source_file_ordinal`（默认 0，0 时省略）；`content.read` 增加可选 `ordinal`（默认 0）并按 `(file_role, ordinal)` 读取；MCP 内容资源 URI 增加可选第 4 段；空帧 `pixel_sha256` 定义为透明显示画布且预览不绘制源像素；显式 `rotated: false` 归一化为省略；指纹与缓存键仅在非 0 时包含 ordinal、标准帧键保持不变；补充 `MAX_GRID_SLOTS = 1,048,576`、导入草稿 `file_refs` 序列化说明；`library_schema_version` 更新为 7（`version_file_refs` 主键 `(version_id, role, ordinal)`）。 |
| v0.8 | 2026-12-17 | 完成阶段 1.3b 模型分析调度：可控测试时钟 `SHIORI_TEST_CLOCK_RFC3339` 门控；`admin.analysis.provider.*`/`settings.*`/`policy.*`、`admin.analysis.batch.preview`/`submit`、`analysis.coverage`、`admin.analysis.usage`；HTTP JSON 提供方协议与语义/文本/视觉输入输出 schema；schema v6 分析设置/策略/提供方/单元/结果/向量/用量/出域日志表与失效/复用/预算/并发/窗口/恢复语义；`analysis_batch` 任务结果与 `get_job` 变体。 |
| v0.7 | 2026-12-17 | 完成阶段 1.3a 帧模式：`explicit`/`files` 与多文件 `files[]` FileRef（角色唯一、每文件技术事实）；`FrameStructureSpec.frames` 与 `rotated`/`trim`/`source_size`/`pivot`/`empty` 语义和校验错误；Sequence 支持 `fps` 或等长正 `frame_durations_ms`；`frame_structure_summary`/`SearchFacts` 增加 `frame_durations_ms?`/`total_duration_ms?`；预览按帧来源文件渲染并支持旋转/裁边，指纹使用帧来源文件 Blob 与时长/几何证据；`library_schema_version` 更新为 5（`version_file_refs.technical_facts_json`）。 |
| v0.6 | 2026-12-17 | 澄清 `facets.list` 序列派生 facet（§8.15）：传入 `playback_frame_count`、`fps`、`loop` 任一过滤条件时，三个 facet 按候选匹配到的同一序列统计；未传序列相关条件时按默认序列/版本摘要统计，与 `assets.search` 卡片的 `facts` 一致。 |
| v0.5 | 2026-12-17 | 明确迁移全部待执行步骤在单一事务中提交、任一步失败整体回滚并保留备份；明确 GC 删除 `blobs` 元数据行前重新确认无有效引用；明确会话请求配额为批量/内容配额拒绝与速率超限均不计数，并计入 MCP 适配器内部 `session.info` 与多步方法调用；明确 `committed` 草稿在关联任务终态后由维护周期清理；明确 `test_support` 在 release 构建下为禁用占位。 |
| v0.4 | 2026-12-17 | 明确故障注入与测试处理器开关仅调试构建（`debug_assertions`）且 `SHIORI_ALLOW_TEST_FAULTS=1` 时生效，release 构建忽略所有测试环境变量；同步设计书/实现计划版本引用。 |
| v0.3 | 2026-12-17 | 明确会话配额/限流执行语义（§6.4）、启动自动前向迁移与迁移前备份、库/运行时及导入根双向隔离、保留策略自动 GC 与草稿清理、`refresh` 取 `max(now+ttl, 当前过期时间)`、`replace_content` 默认预览 outbox、幂等记录覆盖 unchanged 成功响应、搜索 inline 预览按需生成语义；`library_schema_version` 更新为 4。 |
| v0.2 | 2026-12-17 | 兼容扩展：`ServerInfo` 增加可选 `pid` 与 `event_seq`。 |
| v0.1 | 2026-12-17 | 建立 MVP Core API 契约：传输、会话、方法、错误、存储语义、样本清单、预览与指纹。 |
