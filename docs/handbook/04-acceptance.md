# 验收与设计覆盖表

| 项目 | 内容 |
|---|---|
| 版本 | v0.35 |
| 日期 | 2026-12-31 |
| 依据 | [设计书 v0.43](../DESIGN.md) · [实现与交付计划 v0.41](../IMPLEMENTATION.md) |

每次发布从空环境运行一遍，再用前一交付点的合成库升级复测。首轮验收从 MVP 的 A 至 D 四份素材开始。使用真实 SQLite、文件系统、Core API 与独立进程，保存能让下一位开发者重做同一实验的输入和结果。

**完整版签收状态（2026-12-24）**：阶段 0.1–3.3 与阶段 4.1–4.3、5.1–5.3、6.1–6.3、7 的本地 Linux 自动验收证据已齐；2026-12-24 对阶段 4.1–7 进行独立复验并修复审查缺陷（候选隐藏优先级与契约一致、标签/集合访问不变、表格预览内存界限、Spine 缺页样本、试听缓存校验、真实 MOC3 公共头与二进制贴图降级、failover 写权证明、数据库未来版本检查），应用版本升级至 0.3.0，复验记录与命令见[0.3.0 完整版复验记录](#030-完整版复验记录2026-12-24)；阶段 7 见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)，完整版设计条目逐行证据见[设计覆盖表](#设计覆盖表)。以下条件仍未验证，不得标记为已验证：Windows 原生构建/运行、Arch 实机 makepkg/pacman、GitHub Actions 实跑、真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实跨主机/TLS 终止代理、发布版桌面二进制与原生 GUI 手工点击走查、完整版 release profile 发布工件重建。各阶段记录保留阶段签收时的测试计数快照；2026-12-24 阶段 7 复跑后的当前计数见阶段 7 记录与设计覆盖表。2026-12-26 的代码结构重构复验见[结构重构复验记录](#代码结构重构复验2026-12-26)，应用版本 0.3.1 的优化迭代见[0.3.1 优化迭代验收记录](#031-优化迭代验收记录2026-12-26)。 2026-12-30 完成应用版本 0.4.0 多库工作区与控制层的本地 Linux 自动验收（应用版本 0.4.0；库 schema 保持 v23；Hub state schema v2；MCP 工具面保持 21 个与档位 13/15/21、工作区模式只读 13 个），见[0.4.0 多库工作区与控制层验收记录](#040-多库工作区与控制层验收记录2026-12-30)；2026-12-31 完成本地导入增强（静态图 JPEG/PSD、`.tpsheet`、`pmx` 识别、上传/包上限与桌面多格式导入及任意条目移除），见[导入增强：多格式/多文件包与条目移除（2026-12-31）](#导入增强多格式多文件包与条目移除2026-12-31)；未验证平台与实机项继续保留。

| 交付点 | 执行范围 | 发布证据 |
|---|---|---|
| [MVP](./01-mvp.md) | 阶段 0.1 至 1.2，双平台建库、双会话、事务恢复、受控导入与 6 个只读工具 | 样本清单、选材调用记录、像素和源文件摘要、恢复测试结果、可运行产物 |
| [v1](./02-v1.md) | 累加至 3.3，MVP 升级、15 个工具、分析调度、批量补标、混合检索、监督与内容交付 | 模型用量与覆盖率、检索对照、权限矩阵、并发与 GC 测试、迁移备份演练、安装复测 |
| [完整版](./03-full.md) | 累加至 7，全部设计条目、后续能力、每个格式族与联合流程（已实现并完成本地自动验收，见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)） | 历史库升级报告、兼容清单、模型切换记录、跨库恢复、多租户协作与联合工作流结果；未验证外部条件单独列明 |

## 检索评估

先记录查询想要的结果，再运行检索。每项任务写下查询原文、显式条件、允许的资产和版本、可接受的序列或帧区间、必须排除的候选、证据位置和判定理由。允许多个正确答案，单独标注确实无解的任务。

| 任务 | 操作与判定 |
|---|---|
| 精确项 | 按文件名、短中文词、英文别名和系列分别查找，记录第一个正确结果的排名 |
| 多重约束 | 查询 7 帧、12 FPS、单次播放的透明图集。检查同一个 Sequence 满足全部条件，帧条与该序列逐帧对应 |
| 探索式 | 让 AI 在中性文件名和相似干扰项中选择适合角色脚下的素材，按预先标注的用途和方向评分 |
| 帧级 | 分别查起始、峰值、消散和指定方向，核对帧键、几何与版本。相邻帧集中命中时检查资产级结果的多样性 |
| 无解 | 添加样本库里确实缺少的硬性规格，期望返回空结果。记录系统回显的条件及调整建议 |
| 新鲜度 | 预热缓存，暂停索引消费，依次换版、移入回收站、改权限并立即重查。核对候选、计数、预览、链接、游标和已生成的卡片编号 |
| 续选与跨媒体 | 用已选帧找相似素材，核对候选顺序和版本。用一段对白或一张画面定位媒体时间范围，验证导出清单 |

### 计量方法

1. 冻结样本版本、可见范围、查询集、预览预算、模型与索引代次。先跑词法基线，再逐项加入文本向量、图文向量、融合和重排。对同一组查询保存每轮候选、命中理由和错误选择。用独立保留集复测调参后的结果。
2. 离线统计 Recall@K、MRR、nDCG 和无结果率。单列有解任务返回空结果与无解任务错误返回候选的数量。按命名素材、无描述素材、语言和帧级查询分别报告。
3. 端到端从 AI 第一次为任务调用工具算起，到它根据卡片和预览选中正确版本或帧为止。计入查询改写后的再次搜索、详情、预览、重试和为决策发出的其他调用。另记原文件传输和导出任务的成本。
4. 保存任务成功率、错误选择率、每次任务的文本量、图片数、字节数、估算 token、p95 延迟、超时和重试率。记录样本规模、机器配置、并发、冷启动与热缓存条件。把无命中查询、AI 改写和最终选择脱敏后用于改进别名与标注。

设计目标是 AI 在 1 至 3 次调用内获得足以判断的候选和预览。下表给出首轮试验的建议目标，用实测样本量和基线校准，报告同时列分子和分母。

| 指标 | 计算方式 | 建议目标 |
|---|---|---|
| 已知项 Top-5 命中率 | 前五名含目标的已知项查询数 / 有解的已知项查询数 | ≥ 95% |
| 探索式 Top-5 可用率 | 前五名含至少一个可接受候选的探索查询数 / 有解的探索查询数 | ≥ 80% |
| 三次内正确选择率 | 三次工具调用内选对版本或帧的任务数 / 全部有解选材任务数，包含失败和超时 | ≥ 85% |

每轮逐条检查显式硬约束，逐条核对可见性与当前版本。任一违反硬约束的候选、越权内容、已删除资产或作为当前结果出现的过期版本都记为失败。显式请求并获准读取的历史版本单独验证。

## 延后分析与批量补标

先用 MVP 的 A 至 D 验证基础路径。升级到 v1 后，另建一个有 103 份活跃素材的“特效”集合。其中一份已有人工描述，另一份只有可供检索的模型建议，其余 101 份待整理。各用例从对应的初始库副本开始，记录 Core 调用 provider 的次数、输入摘要、任务结果和权威修订。

| 场景 | 操作 | 预期结果 |
|---|---|---|
| 新库与历史库 | 在默认配置下导入 A 至 D，搜索并读取 A。升级后启用自动向量维护，再新增一份素材 | 初次导入和搜索的外部调用为零。只有新增素材触发向量计算，A 至 D 留待手动或定时补算 |
| 手动补算 | 选择 A 至 D 中的序列预演，正式提交两次相同的请求，关闭 UI | 预演显示范围和用量，外部调用为零。两次提交对应同一任务。CLI 可查进度，静态图 D 在范围外 |
| 定时批量 | 用可控时钟跨过窗口起止时间，在部分帧完成后重启 Core | 只在窗口内派发新调用，已完成帧得到复用，其余帧在有效窗口续跑。部分完成的序列单列帧进度 |
| 预算与并发 | 用固定计价样例，每次 2 元，日预算 10 元，并发上限 3。交错提交两批任务和一次计费重试 | 同时在途最多 3 次，当日含重试最多派发 5 次。剩余项显示预算等待，跨日后按原策略继续 |
| 失败与授权变化 | 让部分分析失败，重试失败项。对另一待发批次撤销外发授权 | 已完成项复用，失败项可定位，已撤销授权的输入外发次数为零。基础检索和原件读取可用 |
| 分批补写 | 按缺少描述查询“特效”集合，每批 50 份。分别用原游标续查、首批后重连并重查两种方式跑完同一份初始清单 | 两次均补齐相同的 102 份素材，每批分别为 50、50、2 份。人工描述及其来源保留，最终描述覆盖率为 103/103 |
| 费用归属 | 用 `metadata_write` 客户端在默认配置下补写一份描述。再单独启用并授权自动文本向量，补写第二份 | 两次写入均可按词法查到。第一份的 Core 模型调用为零，第二份只触发相应文本的向量计算。库级费用记录只含 Core 发起的调用 |
| 并发更改 | 预演后让人类补写其中一项，另一项只换内容版本，再提交原批次 | 两项分别返回 `stale_revision`、`stale_version`，保留人工值。换版项重新看预览，成功项可查来源和撤销记录 |
| 索引滞后 | 暂停索引消费（`admin.maintenance.pause_index`/`resume_index`，或 CLI `shiori maintenance pause-index\|resume-index`），连续两次修改描述，先完成新版文本向量，再交付旧结果 | 待补清单以权威字段为准。当前检索使用匹配新输入的结果，视觉向量新增调用数为零。阶段 1.3 证据：`crates/shiori-core/tests/analysis.rs` 的 `pause_index_keeps_analysis_running_and_defers_index_rebuild`、`crates/shiori-cli/tests/analysis.rs` 的维护命令验证，以及[阶段 1.3 实测验收记录](#阶段-13-实测验收记录)的新鲜度验收 |
| 覆盖率 | 对照初始集合中已有人工描述、仅有模型建议和部分帧已处理的素材，逐项核对 UI 与 CLI | 正式描述初始为 1/103，模型建议分开统计。部分完成的序列在全部适用帧完成后计入该项完整覆盖数 |
| 检索覆盖 | 在视觉索引为空、部分建立和全部建好时，用相同的画面偏好查询同一集合 | 结果标明各次实际使用的检索方式和覆盖情况。三次均能按缺失字段找到同一批待补素材 |

## MCP 与能力矩阵

每个工具分别检查 `tools/list`、实际执行、结果中的资源读取和会话撤销后的响应。MVP 先跑前六行。v1 用 stdio 与回环 HTTP 各跑全表。三档按包含关系判断；导出为只读工具，直接校验库与运行时目录之外的绝对目标目录。

| 工具 | 首次交付 | 最低档位 | 逐项判定 |
|---|---|---|---|
| `search_assets` | 1.2 | `read_only` | 显式条件优先，过滤先于 Top-K，联络表与卡片编号一致。阶段 2 验证仅按缺失字段分页；阶段 5.2 文本卡片展示 `timed_match`/`timed_matches` 与带 `track_id`/`start_ms`/`end_ms` 的 `content_locations`（过滤字段与 facet 集合不变）；阶段 5.3 过滤 schema/透传 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group`，卡片 `content_locations`（`model_*`/`spine_*`/`live2d_*`）在文本中输出 `asset_class` 与 `kind`/定位符/摘要 |
| `get_assets` | 1.2 | `read_only` | 批量读取的版本、修订和帧摘要与选中项对应 |
| `get_previews` | 1.2 | `read_only` | 预览与帧指纹可回查，缓存重建后可复现；阶段 5.2 支持可选 `timed`（帧条/联络表，`track_id/start_ms/end_ms/sample_rate_hz/playback_fps`）映射 `previews.timed`，拒绝与候选/序列/帧键混用及非法 kind，文本列出目标时刻/源 PTS/源帧键/轨道；阶段 5.3 支持模型模式（`kind = "model"` 或 `model` 选择器，与 `timed`/候选/序列/帧键互斥，`view`/`views` 与 `time_ms`/`sample_ms` 别名互斥），映射 `previews.model` + `previews.read`，返回 `PreviewManifest.model`/PNG/资源链接并展示 family/渲染器/主渲染器/fallback/规范化 selector/警告与降级原因 |
| `read_content` | 1.2 | `read_only` | 指定版本字节摘要一致，资源期限和范围生效，文本截断有标记 |
| `list_facets` | 1.2 | `read_only` | 受控取值、别名和统计与有效候选一致；阶段 5.3 显式字段支持 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group`（默认 12 项不变，未知/非模型计入 `unknown_count`，隐式访问范围裁剪一致） |
| `get_job` | 1.2 | `read_only` | 进度可追踪，终态稳定，按会话隔离；阶段 5.2 摘要 `media_index` 任务状态、阶段与检查点（不泄露隐藏资产） |
| `update_metadata` | 2 | `metadata_write` | 核对补标的版本与修订前提、人工值保护、幂等重试、受限字段、逐项冲突和回滚 |
| `update_collections` | 2 | `metadata_write` | 集合增删改与成员变更可审计，内容位置和访问范围独立 |
| `import_assets` | 3.1 | `full_content_write` | 预演与正式导入逐项对应（含预检失败项按原索引与错误保留在任务结果），重试复用同一任务 |
| `replace_asset_content` | 3.1 | `full_content_write` | 新版本与旧帧结构继承检查可复验 |
| `set_frame_structure` | 3.1 | `full_content_write` | 只改播放语义也生成新版本，旧帧引用可复现 |
| `move_assets` | 3.1 | `full_content_write` | 并发移动有冲突反馈，资产身份可追踪 |
| `delete_assets` | 3.1 | `full_content_write` | 进入回收站后立即从当前检索中移除 |
| `restore_assets` | 3.1 | `full_content_write` | 保留期内恢复成功，位置冲突和已清除状态可区分 |
| `export_assets` | 3.2 | `read_only` | 直接目标目录安全校验生效（拒绝库/运行时目录内、符号链接与既有目标），核对原子交付、源版本与清单；阶段 5.2 支持 `spec.mode = "timed_frames"` 与 `spec.timed` 透传，文本显示 timed 帧数与交付路径，旧模式兼容 |
| `find_similar` | 4.1 | `read_only` | 参考资产/帧或候选集项校验（`invalid_reference`），无提供方/无索引稳定错误，成功排序、同源/近似副本、帧级、编号预览与游标绑定；阶段 5.2 参考支持 `track_id`/`time_ms`（候选形式禁止），文本展示参考时间与 `timed_match`/`timed_matches` |
| `manage_candidates` | 4.1 | `read_only` | 六种动作严格按动作校验字段；会话隔离、解析状态与提示、捕获版本预览、捕获修订写回与过期/不存在不泄露 |
| `cancel_job` | 4.1 | `read_only` | 排队取消、执行中请求、已取消幂等、终态保留已发布输出摘要；所有权与不可见任务不泄露 |
| `get_capabilities` | 4.1 | `read_only` | 有效档位、`visible_tools`（阶段 4.1 为 11/13/19，4.3 为 12/14/20，5.1 起为 13/15/21）、任务范围、候选集限额与大小上限；不泄露令牌 |
| `get_rights` | 4.3 | `read_only` | 已知/未知字段、派生状态、复核值、来源与可选历史；字段过滤、隐藏资产 `not_found`、不可读字段 `out_of_scope`，不泄露不可读字段；未知字段/非法参数 schema 拒绝 |
| `inspect_content` | 5.1 | `read_only` | `formats`/`inspect`/`units`/`read_unit`/`preview` 按动作严格校验；返回 Core `content.*` DTO 与格式/解析状态/工具版本/定位符/截断摘要；HTML/SVG 只输出静态文本；隐藏资产/版本/单元 `not_found`；非帧 `get_previews` 保持 `unsupported_type` 且不伪造预览；阶段 5.2 增加 `audition`（映射 `content.audition`，音频 base64 仅在 `structuredContent.data_base64`、文本不回显大对象），`inspect`/`units`/`preview` 展示轨道、`timed_index`、时间线与时间定位（`tool_missing`/`no_audio_track`/`unsupported_asset_class` 原样透传）；阶段 5.3 扩展 `formats` 渲染器可用性/降级、`inspect` 模型摘要/`render_state`/材质/动作/皮肤/表情/动作组/贴图/依赖文本、`units` 按模型 kind 过滤、`preview` 的 `kind = "model"`/`selector`（返回摘要与 `previews[]` 引用、不内嵌图片；非模型提供 `selector` 稳定 `selector_not_supported`） |

在完整授权条件下，当前完整版工具面共 21 个工具，三档分别可见 13、15、21 个工具：13 个只读工具（`search_assets`、`get_assets`、`get_previews`、`read_content`、`list_facets`、`get_job`、`export_assets`、`find_similar`、`manage_candidates`、`cancel_job`、`get_capabilities`、`get_rights`、`inspect_content`）、2 个元数据写工具（`update_metadata`、`update_collections`）与 6 个内容写工具（`import_assets`、`replace_asset_content`、`set_frame_structure`、`move_assets`、`delete_assets`、`restore_assets`）。历史演进：v1 完整授权为 7/9/15；阶段 4.1 扩展为 11/13/19；阶段 4.3 为 12/14/20；阶段 5.1 起为 13/15/21，阶段 5.2/5.3/6.x/7 档位与工具数保持不变。阶段 5.2 扩展 `inspect_content`（`audition` 试听与时间线/轨道/索引输出）、`get_previews`（可选 `timed` 定时预览）、`export_assets`（`spec.mode = "timed_frames"` 与 `spec.timed`）、`find_similar`（`track_id`/`time_ms` 时间参考与 `timed_match(s)`）、`search_assets`（时间定位文本）与 `get_job`（`media_index` 阶段/检查点摘要）。阶段 5.3 扩展 `get_previews`（模型模式与 `ModelPreviewSelector`）、`inspect_content`（`formats` 渲染器、`inspect` 模型摘要、`units` 模型 kind、`preview` `kind = "model"`/`selector`）、`search_assets`（六个模型过滤字段与模型 `content_locations` 文本）与 `list_facets`（六个显式模型 facet，默认 12 项不变）。阶段 6.1 保持 21 个工具与 13/15/21，不新增 MCP 工具：MCP 为单库绑定，跨库注册、检索与移动由 `shiori-hub`、CLI `shiori hub` 与桌面只读“多库”视图提供，`admin.transfer.*` 与 `transfer.exported`/`transfer.imported` 不改变工具 schema。阶段 6.2 保持 21 个工具与 13/15/21，不新增 MCP 工具：远程 TCP、租户归属、主机接管与独立只读检索服务由 Core 管理通道（`admin.tenant.*`/`admin.search_service.*`）、Hub、CLI 与桌面只读状态提供，远程 MCP 经本地运行时或 TLS/SSH 受保护入口。阶段 6.3 保持 21 个工具与 13/15/21，不新增 MCP 工具：`events.watch`、`assets.merge_metadata`、`assets.merge_frame_structure` 与仅 admin 的 `admin.conflict_decisions.list` 面向人类 CLI/桌面与适配器，AI 继续用 `update_metadata`/`set_frame_structure` 接收 `stale_revision`/`stale_version`，合并入口在 CLI/桌面而非新增 MCP 工具；阶段 7 联合验收无工具面变化。应用版本 0.4.0 工作区模式保持工具表 21 个与档位 13/15/21 不变，仅由适配器固定暴露/允许 13 个只读工具（写工具返回 `capability_required`/`workspace_read_only`），只读工具可选 `library`、`search_assets` 可选 `libraries`，单库模式不变。验证能力变动通知、旧列表调用、短期资源、分页及批量部分成功。对写命令重放相同幂等请求，检查重复效果、跨会话隔离和并发冲突。HTTP 传输除工具矩阵外，核对回环绑定、Host/Origin/Authorization 校验、4 MiB/媒体类型/方法/路径拒绝、batch 与 SSE 通知顺序、202 无体和无 GET/DELETE 端点（见 [MCP 契约 §8](../contracts/mcp.md)）。

按设计书 §7.4 逐族复验错误与调用者的下一步。检查参数修正、重新读取、申请授权、退避和终止的提示是否对应。记录错误码、重试属性与允许披露的资源信息。

| 用例 | 错误族 |
|---|---|
| 参数、存在性或类型 | `invalid_request`、`not_found`、`unsupported_type` |
| 授权范围和能力 | `capability_required`、`out_of_scope` |
| 修订、版本和状态冲突 | `stale_revision`、`stale_version`、`conflict` |
| 配额、任务和内部失败 | `rate_limited`、`job_failed`、`internal` |

## 处理器替换与素材交付

| 阶段 | 复验操作 | 预期结果 |
|---|---|---|
| 1.1 | 用两种已注册的裁切实现处理同一图集 A，分别核对 `f04` 与帧条 | 同一请求得到相同的源矩形、帧序和解码后像素，各自缓存与清单能识别实现和版本 |
| 3.2 | 分别在处理器超时、产物缺帧和交付前撤销权限时检查目标目录 | Core 记录对应的失败原因，清理本次临时产物，目标目录保留执行前的内容；全有或全无发布不留下部分清单/文件 |
| 3.2 | 直接导出样本 A，再显式另存为一份序列资产 | 导出后资产数与原值相同；交付记录/清单摘要与目标文件一致；另存后增加一个资产，按 `derivation` 与 `derived_from` 关系可定位原版本，选择序列/全部/帧与重复/空帧保留符合契约 |
| 3.2 | 受限字段写入、超阈值批量删除与管理员提前清除 | 被拒返回稳定错误码与审批字段；`dry_run` 不创建审批；批准后重发/执行校验主体、参数与预览摘要并一次性消耗；过期/撤销/已消费/不匹配有明确错误 |
| 3.2 | 备份当前库后恢复到全新目标路径并启动 | 备份清单/哈希/Blob 校验通过；恢复库保留库 ID、权威内容/审计/分析配置/导入根，撤销旧会话需重签，派生清空可重建，queued/running 任务与交付标失败；索引重建与任务诊断给出稳定计数与发现 |
| 3.3 | 在干净 Linux 与 Windows 环境安装 release 工件并跑首个搜索任务 | 可执行文件、安装说明、`RELEASE.json`、`SHA256SUMS` 完整；Core+CLI+stdio/HTTP MCP 冒烟通过，归档输出；Arch 包安装验证通过 |
| 5.2 | 在缺少视频处理器的环境请求视频抽帧，再请求图集预览 | 视频抽帧报告能力缺失，图集预览正常返回 |
| 5.2 | 仅升级 FFmpeg，重启后用相同参数再次生成火花帧条并导出 | 新请求按新工具版本生成缓存，两次交付清单各自记录实际工具版本 |
| 5.2 | 对照火花片段的预览、PNG 序列和实际源帧时间戳，另用可变帧率样本复测 | 12 个采样位置逐一对应。只改播放 FPS 时，源帧映射相同，播放时长随之改变 |
| 5.3 | 禁用模型主渲染器后对带贴图与无贴图模型分别请求预览与内容预览 | 带贴图模型返回 `shiori-texture-thumb` 降级清单（`fallback = "texture_thumb"`、保留 `primary_renderer` 与 `model_renderer_fallback` 警告）且源文件可读；无贴图模型 `previews.model` 返回 `unsupported_type`/`renderer_unavailable`，`content.preview` 仍返回 `renderable = false` 与 `render_state.state = "unsupported"` |
| 5.3 | 对三类模型各执行导入、检索、预览、仅换贴图/仅改动作换版、历史版本预览与源包导出复导入 | 历史封面与源文件来自同一版本；同名贴图按包内 role/ordinal 解析；导出包保留 FileRef 角色/路径/哈希并复导入得到相同模型摘要与确定性预览字节 |

## 设计覆盖表

阶段列标出对应实施位置。每个阶段执行与当期能力有关的用例，后续版本沿用已有证据并复测。发布时复制此表，在每行追加实测版本、用例或报告链接、结果和待修正项。2026-12-20 的本地最终验收补齐了阶段 2/3.1 缺陷修复（6 项）与阶段 3.2/3.3 的 Linux 自动测试、端到端脚本、桌面构建和发布脚本证据（见下文各记录）；阶段 1.3、2、3.1 的历史记录保留。Windows 原生构建与运行、Arch 容器 makepkg/pacman 安装冒烟、GitHub Actions 实跑、真实外部模型、原生 GUI 点击与发布版桌面二进制仍未验证，设计覆盖表未逐行签收的条目仍是计划中的验收任务。

| 设计书章节 | 阶段 | 验收证据 |
|---|---|---|
| §1.1 定位 | 1.2、3.3、4.1–7 | 无桌面窗口时经 CLI/MCP/Core API 完成选材、写任务与交付：2026-12-20 本地 `delivery_e2e.py`/`mcp_http_matrix.py` 与阶段 3.2/3.3 记录；阶段 7 `joint_workflow_*` 以 AI 只读会话、人类会话与真实 Hub 在无桌面 UI 条件下完成检索、候选、合并、跨库移动、导出、重连、恢复与 failover，见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24) |
| §1.2 角色与职责 | 0.2、2、3.2、4.3、6.3、7 | 同一资产在 AI、人类、管理员与 Worker 路径上的操作结果；阶段 3.2 `delivery_e2e.py`/`auto_approval.py`、`export_delivery.rs`/`approvals.rs`；阶段 4.3 `rights_revise_validation_status_idempotency_audit_and_metadata_isolation`；阶段 6.3 `collaboration_end_to_end_cursor_actor_approval_export_restore_epoch`（双人类+双 AI）；阶段 7 `joint_workflow_*`（AI/人类/管理员/管理员通道/Worker 任务分工） |
| §1.3 设计原则 | 0.3、3.3、4.2、6.2、7 | 清空派生层再重建与权威不变：阶段 3.2 `ops.rs::backup_restore_roundtrip_clears_runtime_and_rebuilds`、`maintenance rebuild-index`、`delivery_e2e.py`；阶段 4.2 `phase4_2::local_selection_and_mixed_search_survive_external_outage`；阶段 6.2B 独立检索服务降级与复核 `phase6_2b::search_service_review_drops_out_of_scope_and_rejects_invalid_responses`；阶段 7 `joint_workflow_*` 中模型切换前后 `authority_fingerprint` 一致、备份恢复清派生并重定位历史帧/媒体 |
| §1.4 范围边界 | 3.3、5.1、5.2、5.3、6.1–6.3、7 | 支持格式/权限/协作/部署边界清单见各阶段记录与 [INSTALL.md](../../packaging/release/INSTALL.md) §8；`check-versions` 与 `INSTALL.md` 已核对；`RELEASE.json` 仅在 0.3.0 本地 debug 工件打包校验/冒烟中核对（完整版 release profile 工件未重建）；本地 V4/V14 历史库与 v23 迁移、平台边界见阶段 7 记录；Windows 原生、Arch 实机、CI 实跑、真实模型/专用运行时/TLS 代理、发布版桌面二进制与 release 工件重建仍未验证（单独列于下表） |
| §2 术语 | 0.1、1.1、2、4.1–7 | 样本对应的资产、版本、文件、帧、位置、集合、任务、候选集、权利、访问规则、租户、通知实例与冲突决定引用图 |
| §3.1 进程与职责 | 0.2、3.3、4.1、5.2、6.1–6.3、7 | 单实例、独立重启、双平台通信、并发客户端；阶段 3.2 `crates/shiori-core/tests/ops.rs` Core 重启/升级与迁移；阶段 3.3 `crates/shiori-mcp/tests/http_transport.rs`（11 项）与本地 `mcp_http_matrix.py`；桌面 `apps/desktop/src-tauri/src/lib.rs` 48 项与 `ConnectionGate`/`StatusView`；`crates/shiori-hub` 独立协调器与 `shiori-search` 独立只读服务（阶段 6.1/6.2 记录）；阶段 7 `joint_workflow_*` 真实双库+Hub+两租户、Core kill/restart、Hub failover 与 `tenant_b_thread` 并行；Windows 原生运行待验证 |
| §3.2 权威、派生与视图 | 0.3、1.1、4.2、5.x、6.2、7 | Worker 输出来源、任务重放与版本核对；阶段 3.2 `ops.rs::backup_restore_roundtrip_clears_runtime_and_rebuilds`；阶段 4.2/5.1/5.2/5.3 派生失效与懒重建（`phase4_2`、`phase5_1::schema_v18_migration_backup_restore_and_content_rebuild`、`phase5_2a::timed_restore_clears_derived_and_rebuilds_track_and_preview`、`phase5_3::schema_v20_to_v21_migration_backup_restore_lazy_rebuild_and_index_rebuild`）；阶段 6.2B 快照物化与 `phase6_2b::search_service_auto_sync_corrupt_snapshot_rebuild_and_concurrency`；阶段 7 恢复后清派生并重建检索/预览/媒体索引且 `authority_fingerprint` 不变 |
| §3.3 信任边界 | 0.2、5.1、6.1、6.2、7 | 桌面 Core 生命周期测试验证窗口仅经管理通道与独立进程交互；阶段 5.1 PDF/ZIP 受控外部工具与 HTML/SVG 静态输出（`phase5_1::pdf_zip_opaque_formats_limits_and_tool_missing`、`documents_tables_subtitles_locations_search_and_acl`）；`shiori-hub` 与 `shiori-search` 不打开权威数据库/Blob（阶段 6.1/6.2 记录）；阶段 7 多租户 `out_of_scope`/`tenant_mismatch` 与隐藏资产/字段过滤 |
| §3.4 命令与一致性 | 0.3、2、3.1、4.1、6.3、7 | 事务中断、幂等重试、查询只读、事件缺口与批量结果；阶段 3.1 后修复的 dry_run/混合导入幂等/标签晋升回归在 2026-12-20 本地 `regressions.py` 复验；阶段 4.1 `candidate_update_metadata_idempotency_and_prerequisite_order`；阶段 6.3 `events_watch_long_poll_actor_and_visibility`、`metadata_merge_conflicts_choices_history_policy_and_acl`、`frame_structure_merge_versions_diff_audit_and_acl`；阶段 7 重试/幂等导出、`events.watch` 游标去重与审计连续 |
| §3.5 可插拔处理器 | 1.1、3.2、5.2、5.3 | 同一操作替换实现、依赖缺失、缓存区分、产物校验；阶段 3.2 `export_delivery.rs::export_frames_source_files_manifest_limits_and_validation` 记录处理器/工具版本；阶段 5.2 `phase5_2a::timed_missing_ffmpeg_degrades_and_profile_recovers`、`phase5_2b::media_index_cancel_resume_and_tool_missing_degrade`（`ffprobe`/`ffmpeg` 版本缓存与工具缺失降级）；阶段 5.3 内置确定性模型渲染器与 `shiori-texture-thumb` 降级（`phase5_3::model_renderer_disabled_fallback_and_readable_degradation`）；真实专用运行时未验证 |
| §4.1 主要实体 | 0.3、2、3.1、4.x、5.x、6.x、7 | 实体关系、约束、迁移与历史记录集成测试；阶段 4.1 `schema_v15_new_library_and_v14_migration`；4.3 `schema_v16_to_v17_migration_seeds_rights_and_new_assets_are_seeded`；5.1/5.2/5.3/6.1/6.2/6.3 各自 schema 迁移测试；阶段 7 `historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities` 与 `historical_v1_v14_library_upgrades_and_reruns_old_tasks` 验证新表（候选集、权利、内容、时间媒体、模型、转移回执、冲突决定、租户设置） |
| §4.2 Asset、Version 与 Blob | 1.1、3.1、4.1、5.2、5.3、6.1、6.3、7 | 同字节不同播放结构、换版、历史恢复、去重；阶段 3.1 `content_stage3.rs::version_change_invalidates_stale_ai_fields_and_keeps_human_values`；阶段 6.3 `frame_structure_merge_versions_diff_audit_and_acl` 创建不可变结构合并版本；阶段 6.1 `phase6_1::transfer_export_import_finalize_preserves_asset_and_restores_source`；阶段 7 历史资产 A 的 v1→v2→v3（import/structure_update）与 Blob 哈希不变、跨库移动保留版本/Blob、恢复后历史版本可读 |
| §4.3 元数据模型 | 2、3.1、4.3、6.3、7 | 字段来源、策略、自动晋升、人工纠错与回滚；阶段 3.1 `metadata_stage2.rs::tag_promotion_multi_batch_ownership_rollback_and_invalidation`；阶段 4.3 `rights_backfill_revert_and_query_filters_and_facets`、`access_hides_machine_suggestions_and_ocr_evidence`；阶段 6.3 元数据三方合并 `metadata_merge_conflicts_choices_history_policy_and_acl`、`metadata_merge_acl_full_decisions_events_and_relaxed_replay`（人工值保护、字段策略、决定记录）；阶段 7 人工确认写回候选、ACL 收紧后重连读取与恢复保留 |
| §4.4 派生数据与失效 | 1.3、3.1、4.2、5.1–5.3、6.2、6.3、7 | 旧任务晚到、换版与模型切换后的检索/展示；阶段 1.3 记录；阶段 4.2 `phase4_2::switch_preview_submit_activate_rollback_and_spaces`、`scheduled_window_mid_switch_partial_coverage_costs_and_resume`；阶段 5.1 `schema_v18_migration_backup_restore_and_content_rebuild`、5.2 `timed_restore_clears_derived_and_rebuilds_track_and_preview`、5.3 `restored_search_repairs_content_without_inspect`；阶段 6.2B `search_service_auto_sync_corrupt_snapshot_rebuild_and_concurrency`；阶段 6.3 schema v23 恢复递增 `event_stream_epoch`；阶段 7 模型切换保留旧空间向量/新空间向量、回滚后 `visual_index_missing` 再重建 |
| §4.5 生命周期与删除 | 3.1、6.1、7 | 第 7 天边界、恢复、保留策略与共享 Blob 清理；阶段 3.1 `content_stage3.rs::retention_clock_expiry_shared_blob_worker_and_admin_controls`；阶段 6.1 源回收站恢复 `phase6_1::transfer_conflicts_placement_source_changed_and_stale_operations`；阶段 7 断线期间 trash/restore、跨库移动源进入回收站后恢复语义、恢复后保留 trashed 状态与 Blob |
| §4.6 库格式 | 0.2、3.2、4.1–6.3、7 | 迁移前备份、异地恢复、相对引用与重建；阶段 3.2 `ops.rs` 的 `backup_*`、故障恢复与 `schema_v13_to_v14_migration_failure_rolls_back_and_retry_succeeds`；阶段 4.1–6.3 各自迁移/备份测试（v15→v16→v17→v18→v19→v20→v21→v22→v23）；阶段 7 `historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities`、`historical_v1_v14_library_upgrades_and_reruns_old_tasks`（备份 `migration-v4-to-v23-*`/`migration-v14-to-v23-*`、旧库只读）与 `historical_migration_failure_rolls_back_and_newer_schema_exits_code_4`（失败回滚、重试生成第二备份、未来 schema 24 退出码 4 且不写备份）；核心契约 [Core API §1.3/§8.42](../contracts/core-api.md) |
| §5.1 帧模型 | 1.1、1.3、5.2、5.3、6.3、7 | 四种帧模式、命名序列、逐帧时长；阶段 1.1/1.3 记录；阶段 5.2 `phase5_2a::timed_sampling_plan_targets_mapping_and_geometry`（共享有理采样映射）；阶段 5.3 `FrameMap.mode=none`（`phase5_3::gltf_glb_obj_import_preview_units_and_cache`）；阶段 6.3 `frame_structure_merge_versions_diff_audit_and_acl`；阶段 7 历史资产 8 帧含空帧、v1/v2/v3 结构保留与恢复后历史帧预览 |
| §5.2 切分示例 | 1.1、1.2、3.1、6.3、7 | A/B 8 槽位与 7/8 播放帧像素核对、混用校验失败；桌面 `playbackStage.test.ts` 5 项；阶段 3.1 `detect_sample_a_alpha_grid_and_single_fallback`；阶段 6.3 帧结构合并版本与差异；阶段 7 人工改 FPS 24→30 及三方合并产生 v2/v3、历史帧键稳定 |
| §5.3 入库检测 | 3.1、5.1、5.2、7 | 描述解析、人工指定、检测草稿与单图回退；阶段 3.1 记录；阶段 5.1 `phase5_1::atlas_formats_parse_geometry_sequences_and_missing_dependencies`、`godot_and_unity_descriptions_parse_dependencies_and_reparse_on_replace`；阶段 5.2 时间媒体探测与降级；阶段 7 合成 PNG/Spine/glTF/时间媒体文件包导入与历史库旧资产保留 |
| §5.4 预览与帧读取 | 1.1、3.1、5.2、5.3、6.2、7 | 多底色/编号/单帧/帧条/播放预览；阶段 3.1 记录与 `playbackStage.test.ts`；阶段 5.2 `previews.timed`/`phase5_2b::media_index_subtitles_transcription_ocr_search_audition_and_version_isolation`；阶段 5.3 `phase5_3::spine_and_live2d_import_units_previews_and_selectors`、`model_cached_primary_preview_refuses_rebuild_when_renderer_disabled`；阶段 6.1 路由预览读取；阶段 7 `previews.timed`/`previews.model`、历史预览读回与恢复后重建 |
| §5.5 导出与另存为新资产 | 3.2、5.2、6.1、7 | 原子导出清单、视频采样与播放时间、独立资产及来源关系；阶段 3.2 `export_delivery.rs`（11 项）、`crates/shiori-mcp/tests/export_tools.rs`、`crates/shiori-cli/tests/delivery.rs`（2 项）；阶段 5.2 `phase5_2a::timed_video_import_preview_export_save_as_and_replace`、`save_as_timed_selection_errors_and_source_export_asset_class`；阶段 7 `frames`/`timed_frames`/`source_files` 导出清单逐项大小与 SHA-256 校验、`timed_frames` 目标数与帧清单一致、跨库移动后源包导出四类文件与主 Blob 哈希 |
| §5.6 引用与失效 | 1.2、3.1、4.1、6.3、7 | 同名帧换版、旧版显式读取与过期引用反馈；阶段 4.1 候选集捕获版本/修订与 `version_changed`；阶段 6.3 `stale_version` 与历史版本保留；阶段 7 候选集换版提示与当前版本 v3、历史 v1/v2/v3 读取、帧结构合并 stale_version 与恢复后历史引用可读 |
| §5.7 能力边界 | 2、3.1、4.3、5.x、6.3、7 | 语义标注与播放参数三档检查；阶段 4.3 独立读取规则与字段范围；阶段 5.1–5.3 各类内容查询/预览/试听/模型选择器能力降级；阶段 6.3 合并命令的 `metadata_write`/`full_content_write` 边界；阶段 7 AI 只读、人类内容写、管理员通道权限矩阵与隐藏字段 `out_of_scope` |
| §5.8 扩展类型 | 5.1、5.2、5.3、6.1、7 | 各类文件包、渲染与定位、缺失能力提示与目标运行时复验；阶段 5.1/5.2/5.3 记录；阶段 6.1 模型文件包跨库保留 FileRef 角色/路径/哈希（`phase6_1::transfer_model_package_preserves_files_and_lazy_derivations`）；阶段 7 Spine 包跨库移动后目标库可 inspect/preview 且源包与主 Blob 哈希一致；真实目标引擎/专用运行时加载未验证（见未验证表） |
| §6.1 三档能力 | 0.2、3.3、4.1、4.3、5.1、6.x、7 | 全工具权限矩阵与独立管理员入口；阶段 3.3/本地 `mcp_http_matrix.py`（当时 15）；阶段 4.1/4.3/5.1 MCP 测试；当前 `crates/shiori-mcp/tests/http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation`、`phase5_1.rs`、`phase5_2.rs`、`phase5_3.rs` 与 `crates/shiori-cli/tests/phase5_1.rs` 验证 21 工具/档位 13/15/21；`node scripts/check-versions.mjs --json` 校验工具面；阶段 7 AI 只读、人类 full_content_write、管理员通道与撤销/隐藏字段 |
| §6.2 按效果裁定 | 2、3.1、3.2、4.3、6.3 | 集合与位置、标注与结构、读取与导出的成对测试；阶段 3.2 `export_delivery.rs`、`approvals.rs`、`mcp_http_matrix.py`、`auto_approval.py`；阶段 4.3 `access_field_and_collection_filtering_and_write_boundaries`；阶段 6.3 元数据合并不改版本而帧结构合并产生新版本、`metadata_write`/`full_content_write` 边界 |
| §6.3 会话与范围 | 0.2、3.2、4.1、4.3、5.2、6.1–6.3、7 | 默认只读、续期、撤销、直接导出目标路径安全、候选集会话隔离与任务所有权；阶段 4.3 `access_write_errors_for_hidden_assets_are_not_found`、`access_approval_request_hides_assets_and_fields`；阶段 6.2 租户/配额/TCP `phase6_2a::tenant_get_set_validation_idempotency_audit_and_backup_restore`、`tcp_listeners_authentication_limits_concurrency_and_shutdown`；阶段 6.3 事件 `data.actor`/会话撤销/访问代次；阶段 7 AI/observer 断线重连、旧 token 失效、ACL 收紧后重连、隐藏资产/字段、租户隔离与 failover |
| §6.4 工具执行 | 1.2、3.3、4.1、4.3、5.1、5.2、5.3、6.1–6.3 | 列表变更、隐藏工具与资源读取经 Core 校验；阶段 3.3 `http_transport.rs` 与 `mcp_http_matrix.py`；阶段 5.1–5.3 工具扩展 schema/校验与双传输一致（`phase5_1`/`phase5_2`/`phase5_3` MCP 测试）；前端 `methods.test.ts` 白名单一致性（含于 157 项）；阶段 6.x 新增 admin 方法与事件不改动工具 schema；阶段 7 联合流程使用既有 21 工具语义（无 MCP 变更） |
| §6.5 审批 | 3.2、6.3 | 授权内自动操作、例外审批、过期与换版后重查；阶段 3.2 `crates/shiori-core/tests/approvals.rs`（9 项，含 `approval_request_target_session_id_rules`、`approval_id_metadata_requests_reject_multiple_items`）、`crates/shiori-cli/tests/approval.rs`、`crates/shiori-mcp/tests/approval_tools.rs`、`apps/desktop/src/core/approval.test.ts`、本地 `auto_approval.py`/`delivery_e2e.py`；阶段 6.3 `phase6_3::metadata_merge_restricted_field_approval_and_no_changes_policy` 验证受限字段审批与 `needs_resolution`/`no_changes` |
| §6.6 审计与配额 | 0.3、3.3、4.2、6.1–6.3、7 | 变更差异、追加记录、限流、分页与截断；阶段 3.3 `http_transport.rs::http_jsonrpc_batch_errors_and_core_rate_limit_stay_200`；阶段 4.2 外部/本地用量与出域日志 `phase4_2::provider_deployment_validation_and_locality_usage`、`local_provider_recheck_recomputes_locality_and_outbound_logging`；阶段 6.1/6.2 Hub 协调审计、租户配额 `quota_exceeded` 与 transfer 两端审计；阶段 6.3 决定/合并审计与事件；阶段 7 导出恢复后审计 seq 连续递增、Hub/两端 transfer 事件、租户配额与审计隔离 |
| §6.7 内容安全 | 1.1、1.3、5.1、5.2、5.3、7 | 指令文字按内容展示、超限媒体逐项失败；阶段 5.1 HTML/SVG 静态输出与 PDF/ZIP 预算/工具缺失（`phase5_1::documents_tables_subtitles_locations_search_and_acl`、`pdf_zip_opaque_formats_limits_and_tool_missing`、`content_budgets_reject_incrementally`）；阶段 5.2 受控试听/时间预览与失败降级；阶段 5.3 模型渲染预算/禁用/失败不改权威（`phase5_3::model_text_and_texture_budgets`、`model_render_failure_keeps_authority_and_reports_failed_state`）；资产内容与模型输出按不可信数据处理 |
| §7.1 工具设计 | 1.2、3.3、4.1、4.3、5.1、5.2、5.3、6.x | 任务级工具发现、短说明、规范资源与响应大小记录；阶段 3.3 双传输矩阵与 `mcp_http_matrix.py`；阶段 4.1/4.3/5.1 工具矩阵；当前 `http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation`、`phase5_2.rs`、`phase5_3.rs` 验证 21 工具/13/15/21 与 stdio/HTTP 一致；`merge_*` 等人类合并入口只进 Core API/CLI/桌面，不增加 AI 工具 |
| §7.2 工具面 | 1.2、2、3.3、4.1、4.3、5.1、5.2、5.3、6.1–6.3、7 | 最终工具面 21 个：13 只读 + 2 元数据写 + 6 内容写，档位可见 13/15/21（v1 15 → 4.1 19 → 4.3 20 → 5.1 起 21）；阶段 5.2/5.3 扩展既有工具（timed/model/audition/selector），阶段 6.1/6.2/6.3/7 不新增工具（多库、远程租户、只读检索服务、协作合并入口在 Core API/CLI/Hub/桌面）；证据 `crates/shiori-mcp/tests/phase4_1.rs`、`phase4_3.rs`、`phase5_1.rs`、`phase5_2.rs`、`phase5_3.rs`、`http_transport.rs`、`scripts/check-versions.mjs`（21/13/15/21）与 [MCP 契约 §2.2/§3](../contracts/mcp.md) |
| §7.3 参数与结果 | 1.2、3.3、4.1、5.2、5.3、6.3、7 | 预览模式、条件回显、预演、幂等与部分成功；阶段 3.2/3.3 `export_tools.rs`、`approval_tools.rs`、`content_tools.rs` 与本地 `delivery_e2e.py`/`regressions.py`；阶段 4.1 `phase4_1.rs`；阶段 5.2/5.3 `inspect_content`/`get_previews`/`export_assets`/`find_similar`/`search_assets` 参数 schema 与校验（`phase5_2`/`phase5_3` MCP 3 项各）；阶段 6.3 合并 `choices`/`dry_run`/`needs_resolution`/`stale_version`（Core/CLI `phase6_3`）；阶段 7 候选/导出/audition/模型选择器实际参数与结果核对 |
| §7.4 错误语义 | 0.1、3.2、3.3、4.1、4.3、5.1–5.3、6.1–6.3 | 各错误族、可重试性与权限范围内反馈；阶段 3.2/3.3 `http_transport.rs`、`export_tools.rs`、`approval_tools.rs`、`crates/shiori-cli/tests/approval.rs`/`delivery.rs`/`ops.rs`、`mcp_http_matrix.py`；阶段 4.1 `invalid_reference`/`stale_version`/`stale_revision`；阶段 4.3 `out_of_scope`/`field_out_of_scope`/`not_found`；阶段 5.1–5.3 `tool_missing`/`no_video_track`/`unsupported_type`/`selector_not_supported`/`renderer_unavailable`；阶段 6.1–6.3 `source_changed`/`placement_conflict`/`tenant_mismatch`/`index_generation_changed`/`stale_version`/`needs_resolution`/`write_ownership_unverified`；阶段 7 错误码与不泄露隐藏内容 |
| §7.5 内容与上传 | 1.2、3.1、5.1、5.2、5.3、6.3、7 | 资源期限、受控上传、原始内容与文本范围读取；阶段 3.1 上传/导入预览与一次性消耗；阶段 5.1 `content.read/units/read_unit/preview` 非图片文档；阶段 5.2 `content.audition` 受控 WAV 试听与 `previews.timed`；阶段 5.3 模型选择器与 `content.inspect` 摘要；阶段 7 受控上传不用于自动化（直接导入测试文件包）、受控试听与历史预览读取；资源期限/短期链接测试既有套件通过 |
| §7.6 通过 MCP 分批补标 | 2、3.3、4.1、5.1–5.3、7 | 缺失字段分页、预览、预演、逐项写回、冲突与重连；阶段 3.3 `http_transport.rs::http_search_pagination_missing_fields_errors_and_stale_version`、`mcp_http_matrix.py`；阶段 4.1 候选写回与 `needs_resolution`；阶段 5.x 内容/时间/模型过滤；阶段 7 人类经候选写回确认与 AI 重读候选/当前版本，`needs_resolution` 语义见阶段 6.3 记录 |
| §8.1 检索目标 | 1.2、1.3、5.2、5.3、6.1、7 | 有解选材任务成功率、错选率、调用数与可用性；阶段 1.3 五轮评估与新鲜度验收；阶段 5.2 时间定位/转写/字幕/OCR 检索；阶段 5.3 模型过滤/facet/定位；阶段 6.1 Hub 跨库 RRF/去重/索引代次；阶段 7 联合流程按系列/格式/帧/模型/时间/转写定位并核对候选版本；真实外部模型评估未验证 |
| §8.2 检索信息 | 1.3、2、5.1–5.3、6.1、7 | 事实、语义、关系语境与媒体特征命中样本；阶段 1.3/2 记录；阶段 5.1 内容单元文本与定位；阶段 5.2 字幕/转写/OCR 单元与时间定位；阶段 5.3 模型名称/动作/皮肤/表情/材质/贴图与 `content_locations`；阶段 6.1 跨库来源库/重复来源/共享版本；阶段 7 系列/格式/模型/转写/字幕/相似检索实际命中 |
| §8.3 入库流水线 | 1.1、1.3、5.1–5.3、7 | 源版本、模型、覆盖率、局部失败与重放；阶段 1.1/1.3 记录；阶段 5.1 内容解析/pipeline 与失败隔离；阶段 5.2 媒体索引检查点/取消/续跑（`phase5_2b::media_index_cancel_resume_and_tool_missing_degrade`、`media_index_restart_resumes_from_checkpoint`）；阶段 5.3 模型解析/渲染派生；阶段 7 恢复后媒体索引重建与历史能力重建 |
| §8.4 查询与排序 | 1.3、4.1、5.2、5.3、6.1、6.2、7 | 前过滤、融合、重排、去重与低置信度；阶段 4.1 `find_similar`；阶段 5.2 时间匹配 `timed_match(s)`；阶段 5.3 模型过滤/facet；阶段 6.1 RRF `weight/(60+rank)`、内容指纹去重（`phase6_1::transfer_*` 与 CLI `hub_library_probe_cross_search_dedup_paging_and_routing`）、索引代次游标、离线覆盖；阶段 6.2B 独立检索服务在可见候选/字段掩码内计算词法候选并自动降级（`phase6_2b::search_service_matches_in_process_and_tracks_scope_and_versions`、`search_service_review_drops_out_of_scope_and_rejects_invalid_responses`、`search_service_large_result_truncation_falls_back_with_parity`）；阶段 7 新模型空间 `find_similar` 与 Hub 跨库检索 |
| §8.5 渐进式体验 | 1.2、4.1、5.2、5.3、6.3、7 | 选材记录、预览编号、资源开销与候选复用；阶段 4.1 Core/CLI/MCP `phase4_1` 验证候选/相似/能力/取消；阶段 5.2 `previews.timed`/`audition`；阶段 5.3 模型预览/选择器；阶段 6.3 `events.watch` 增量；阶段 7 AI 候选集有序引用、人类确认、预览抓取版本与重读状态 |
| §8.6 新鲜度与缓存 | 1.2、3.1、4.3、4.4、5.x、6.2、6.3、7 | 索引暂停/换版/删除/范围变更；阶段 3.1 `content_stage3.rs`、阶段 3.2 换版失效回归 `regressions.py`、阶段 3.3 发布冒烟；阶段 4.3 访问代次与游标失效（`access_rules_crud_generations_cursor_and_subject_isolation`）；阶段 5.1–5.3 预览/内容缓存失效；阶段 6.2B 快照指纹/代次缓存与离线跳过重建；阶段 6.3 事件 epoch；阶段 7 访问规则收紧后重连、换版后候选 `version_changed`、恢复后重建与 `find_similar` 缓存复用不新增模型调用 |
| §8.7 评估 | 1.3、3.3、5.2、5.3、6.1、7 | 固定样本基线与对照报告（阶段 1.3 合成样本及 `hybrid_search.rs` 评估测试）；阶段 3.3 本地发布冒烟首搜通过；阶段 5.2/5.3 格式/时间/模型独立样本；阶段 6.1 跨库合并说明；阶段 7 联合流程端到端核对；真实外部模型质量/延迟/计费未验证（单独列明） |
| §8.8 分析调度与覆盖率 | 1.3、2、4.2、5.2、6.2、7 | 触发方式、外发授权、预算并发、失败重试与当前版本覆盖率；阶段 1.3/2 记录；阶段 4.2 `phase4_2::scheduled_window_mid_switch_partial_coverage_costs_and_resume`、`provider_deployment_validation_and_locality_usage`；阶段 5.2 `transcription_failures_local_locality_coverage_and_usage`、`media_index` 检查点；阶段 6.1/6.2 Hub 调度与租户策略隔离；阶段 7 `visual_embedding`/`transcription`/语义批次、模型切换覆盖与本地/外部提供方计数 |
| §9.1 会话候选集 | 4.1、7 | 所有权/限额/TTL/捕获/状态/预览写回：Core `phase4_1::candidate_sets_management_isolation_limits_and_expiry`、`candidate_set_resolution_preview_and_writeback`、`candidate_update_metadata_idempotency_and_prerequisite_order`、`candidate_update_metadata_respects_session_max_batch_size`；CLI `phase4_1::cli_capabilities_candidates_writeback_and_delete`；MCP `phase4_1::capabilities_candidate_lifecycle_candidate_refs_and_writeback`；阶段 7 `joint_workflow_*`（双会话不同顺序、捕获版本、人工写回、换版 `version_changed`、会话隔离与断线后状态）；设计 §9.1、[Core API §8.47–§8.48](../contracts/core-api.md) |
| §9.2 参考帧相似检索（`find_similar`） | 4.1、5.2、6.1、7 | 参考资产/帧/候选项、过滤/同源/去重/粒度/预览/游标：Core `phase4_1::find_similar_visual_search_and_no_index_errors`、`find_similar_reference_shape_errors_are_uniform`；CLI `phase4_1::cli_find_similar_errors_success_and_preview`；MCP `phase4_1::find_similar_validation_visual_provider_success_pagination_and_previews`；阶段 5.2 时间参考/帧命中（`phase5_2b`）；阶段 6.1 跨库读取；阶段 7 `visual_index_missing`→批量视觉向量→admin/AI 结果权限差异→换模型空间/回滚重建；设计 §9.2、[Core API §8.49](../contracts/core-api.md) |
| §9.3 会话能力查询 | 4.1、4.3、5.1、6.x、7 | 有效档位/允许方法/任务范围/候选限额/能力：Core `phase4_1::session_capabilities_per_tier_and_admin`；CLI `phase4_1::cli_capabilities_candidates_writeback_and_delete`；MCP `phase4_1::capabilities_candidate_lifecycle_candidate_refs_and_writeback` 与 `get_capabilities` 21/13/15/21；阶段 4.3/5.1/5.2/5.3 更新工具计数与能力；阶段 7 只读 AI 会话能力边界；设计 §9.3、[Core API §8.46](../contracts/core-api.md) |
| §9.4 任务取消与历史 | 4.1、5.2、6.3、7 | 排队/执行中/终态取消与已发布输出、任务历史：Core `phase4_1::jobs_cancel_queued_terminal_visibility_and_running_export`、`jobs_cancel_running_analysis_cooperative_stop`、`job_history_records_retry_on_restart_recovery`、`jobs_cancel_running_import_preserves_partial_outputs`、`jobs_cancel_queued_save_as_import_and_analysis_cleanup`；CLI `phase4_1::cli_job_cancel_terminal_queued_and_errors`；MCP `phase4_1::cancel_job_queued_terminal_already_cancelled_and_ownership`；阶段 5.2 媒体索引取消/续跑；阶段 7 导出任务 kill/restart 重试历史与恢复后审计连续；设计 §9.4、[Core API §8.50](../contracts/core-api.md) |
| §10.1 能力表与任务局部性 | 4.2、7 | 部署类型/本地能力/共享图文空间/局部性/外部与本地用量：Core `phase4_2::provider_deployment_validation_and_locality_usage`、`local_selection_and_mixed_search_survive_external_outage`、`local_provider_recheck_recomputes_locality_and_outbound_logging`、`index_status_expands_shared_image_text_space_tasks_and_usage`；CLI `phase4_2::cli_provider_deployment_validation_and_capabilities`；阶段 7 provider-a(model-a)/provider-b(model-b) 切换与调用计数；设计 §10.1、[Core API §8.51](../contracts/core-api.md) |
| §10.2 向量空间与索引代次 | 4.2、7 | provider/模型版本/向量空间/代次与旧空间保留：Core `phase4_2::switch_preview_submit_activate_rollback_and_spaces`、`provider_identity_update_synchronizes_active_head_and_degrades_explicitly`、`search_notes_report_each_modality_head_degradation`、`schema_v15_rows_migrate_to_v16_with_external_and_pinned_defaults`；CLI `phase4_2::cli_switch_preview_submit_activate_rollback_and_index_status`；阶段 7 `space_id` 64 位、激活 generation 1、回滚后旧空间向量保留/新空间重建；设计 §10.2、[Core API §8.53–§8.54](../contracts/core-api.md) |
| §10.3 切换、回滚与中断 | 4.2、7 | 预演/固定目标批次/激活/回滚、取消/恢复/重试、模型缺失/超时/身份变化/重建中断：Core `phase4_2::scheduled_window_mid_switch_partial_coverage_costs_and_resume`、`switch_interrupted_recovery_retry_failed_and_old_head`、`switch_provider_failure_timeout_and_identity_change`、`switch_cancel_queued_and_running_pinned_work`、`pinned_missing_provider_reports_provider_missing_wait_reason`、`search_retries_when_head_changes_during_query_call`；CLI `phase4_2::cli_switch_cancel_skips_queued_units_and_keeps_head_unset`；阶段 7 切换/激活/回滚/重建与 `visual_index_missing`；设计 §10.3、[Core API §8.52](../contracts/core-api.md) |
| §10.4 冻结样本比较 | 4.2、7 | 指标/差值/计费/审计且不切换索引头：Core `phase4_2::frozen_sample_compare_metrics_billing_audit_and_head_unchanged`、`compare_retries_when_head_identity_changes_during_query_call`；CLI `phase4_2::cli_index_compare_frozen_samples_and_errors`；阶段 7 切换前后权威指纹不变；设计 §10.4、[Core API §8.55](../contracts/core-api.md) |
| §11.1 权利事实 | 4.3、7 | 7 字段已知/未知、修订/历史/来源/复核、补录/回退、迁移种子：Core `phase4_3::schema_v16_to_v17_migration_seeds_rights_and_new_assets_are_seeded`、`rights_revise_validation_status_idempotency_audit_and_metadata_isolation`、`rights_backfill_revert_and_query_filters_and_facets`；CLI `phase4_3::rights_get_revise_backfill_revert_search_and_errors`；MCP `phase4_3::get_rights_field_filtering_history_and_access_boundaries`；阶段 7 历史资产种子权利、修订 license commercial/期限/复核、AI 读字段与隐藏字段 `out_of_scope`、恢复保留；设计 §11.1、[Core API §8.56](../contracts/core-api.md) |
| §11.2 独立访问控制 | 4.3、7 | 主体/资源/字段/集合规则、默认拒绝/allow 并集/deny 优先、全路径过滤与写边界：Core `phase4_3::access_rules_crud_generations_cursor_and_subject_isolation`、`access_field_and_collection_filtering_and_write_boundaries`、`access_previews_events_jobs_deliveries_and_export_publish_recheck`、`access_candidates_similar_and_coverage_filtering`、`access_hides_machine_suggestions_and_ocr_evidence`、`access_filters_find_similar_results_across_principals`、`access_replay_filters_hidden_fields_assets_and_collections`、`access_jobs_cancel_hidden_outputs_not_returned`、`access_events_filter_source_references_and_invalidated_fields`、`access_events_has_more_and_next_seq_ignore_hidden_events`、`access_metadata_history_filters_hidden_relations`、`access_write_errors_for_hidden_assets_are_not_found`、`access_approval_request_hides_assets_and_fields`、`access_derivation_hides_unreadable_delivery_reference`、`access_scope_is_independent_of_tags_and_collections_and_hides_purged_candidates`；CLI `phase4_3::access_rule_set_list_get_delete_and_errors`；MCP `phase4_3::search_and_facets_support_rights_filters_and_access_rules`；阶段 7 ACL 收紧后重连、候选/相似/搜索/facet/预览/隐藏资产过滤与恢复保留；设计 §11.2、[Core API §8.57](../contracts/core-api.md) |
| §12.1 资产类别注册表与文件包 | 5.1、7 | `asset_classes`、文件角色/相对路径、文件包导入/替换/检测、非 PNG 管线：Core `phase5_1::schema_v18_migration_backup_restore_and_content_rebuild`、`replace_content_stages_single_source_snapshot`、`detect_and_previews_capability_for_non_frame_and_atlas`；CLI `phase5_1::cli_content_formats_inspect_units_read_unit_preview_search_and_read`；MCP `phase5_1::tools_surface_21_and_inspect_schema`；阶段 7 合成 PNG/Spine/glTF/时间媒体文件包导入；设计 §12.1、[Core API §8.59](../contracts/core-api.md)；2026-12-31 导入增强：Core `decodes_jpeg_and_psd_still_images_with_real_mime`/`parses_tpsheet_frames_margins_and_animations`、CLI `cli_import_psd_tpsheet_and_live2d_package_e2e`、桌面 `folder_scan_skips_provenance_and_groups_model_and_atlas_packages`/`package_partition_keeps_package_files_in_one_batch` 与前端 `groupUploadAssets` 断言 |
| §12.2 格式探测、解析与能力信息 | 5.1、5.2、5.3、7 | 格式矩阵/支持版本/解析器/外部工具/缺失降级：Core `phase5_1::atlas_formats_parse_geometry_sequences_and_missing_dependencies`、`godot_and_unity_descriptions_parse_dependencies_and_reparse_on_replace`、`atlas_rotation_degrees_and_libgdx_index_sequences`、`zip_rejects_unsafe_entries_and_cleans_staged_archive`；CLI `phase5_1::cli_content_tool_missing_degrades_pdf_import_and_inspect`；阶段 5.1 记录格式能力矩阵（19 格式/7 类别，`pdftotext`/`unzip` 版本）；阶段 5.2/5.3 格式注册与工具缺失；阶段 7 Spine/glTF/AV 探测；设计 §12.2、[Core API §8.59](../contracts/core-api.md) |
| §12.3 受控预览、检索与内容读取 | 5.1、5.2、5.3、7 | 定位符、分页/范围读取、受控预览、搜索定位与 ACL/隐藏：Core `phase5_1::documents_tables_subtitles_locations_search_and_acl`、`content_preview_title_access_table_budget_subtitles_and_unicode_search`、`ragged_csv_preview_only_materializes_the_visible_rows`、`content_budgets_reject_incrementally`；MCP `phase5_1::inspect_content_actions_formats_units_preview_and_errors`、`inspect_content_hidden_asset_and_restricted_access`；阶段 5.2/5.3 扩展内容单元/时间/模型；阶段 7 `content.inspect` Spine/AV 与恢复后重建；设计 §12.3、[Core API §8.60](../contracts/core-api.md) |
| §12.4 外部工具处理器与安全预算 | 5.1、5.2、7 | PDF/ZIP 外部工具探测、受控执行、缺工具降级、预算/路径安全：Core `phase5_1::pdf_zip_opaque_formats_limits_and_tool_missing`、`zip_rejects_unsafe_entries_and_cleans_staged_archive`、`content_budgets_reject_incrementally`；CLI `phase5_1::cli_content_tool_missing_degrades_pdf_import_and_inspect`；阶段 5.2 ffmpeg/ffprobe 缺工具/超时/损坏降级；阶段 7 本机 ffmpeg n9.1 实跑与无 PATH 跳过；设计 §12.4、[Core API §8.59](../contracts/core-api.md) |
| §13.1 `timed_media` 导入、轨道与派生表 | 5.2A、7 | 容器格式/原始文件包/轨道/时间基/帧表/降级：Core `phase5_2a::schema_v19_migration_backup_restore_and_lazy_rebuild`、`timed_video_import_preview_export_save_as_and_replace`、`timed_audio_only_corrupt_validation_and_tool_missing`、`timed_missing_ffmpeg_degrades_and_profile_recovers`、`timed_audio_with_attached_pic_has_no_video_track`、`timed_restore_version_preserves_timed_media_class`、`timed_unknown_extension_magic_mime_and_deferred_draft_plan`；阶段 7 合成 MKV(ffv1+PCM) 音频/视频轨道、字幕轨、媒体索引；设计 §13.1、[Core API §8.59/§8.61](../contracts/core-api.md) |
| §13.2 受控外部工具与版本探测 | 5.2A、7 | `ffprobe`/`ffmpeg` 受控参数/流式处理/版本缓存：Core `phase5_2a::timed_video_import_preview_export_save_as_and_replace`（工具版本缓存与替换换版）、`timed_missing_ffmpeg_degrades_and_profile_recovers`；CLI `phase5_2::cli_timed_tool_missing_media_index_and_analysis_errors`；MCP `phase5_2::phase5_2_tool_missing_metadata_search_audition_and_timed_validation`；阶段 7 本机 ffmpeg/ffprobe n9.1 实际版本与无 PATH 跳过路径；设计 §13.2 |
| §13.3 共享采样计划与帧时间映射 | 5.2A、7 | 有理数左闭右开、目标生成、显示帧映射/几何/SAR/旋转/VFR：Core `phase5_2a::timed_sampling_plan_targets_mapping_and_geometry`、`timed_reused_source_frames_produce_stable_outputs`；阶段 5.2B VFR 辅助 `phase5_2b::vfr_frame_time_range_and_at_time_helpers`；阶段 7 时间预览/导出 [800,1600)@12Hz 目标与帧清单；设计 §13.3、[Core API §8.61](../contracts/core-api.md) |
| §13.4 定时预览、导出与另存 | 5.2A、7 | 定时帧条/联络表、`timed_frames` 导出、`save_as timed`、播放时长：Core `phase5_2a::timed_video_import_preview_export_save_as_and_replace`、`timed_export_and_save_as_cancel_cleanup`、`timed_preview_multi_frame_budget_and_single_frame_limits`、`save_as_timed_selection_errors_and_source_export_asset_class`、`timed_restore_clears_derived_and_rebuilds_track_and_preview`；CLI `phase5_2::cli_timed_media_end_to_end_preview_export_save_as_audition_transcription`；MCP `phase5_2::phase5_2_timed_preview_export_audition_and_find_similar`；阶段 7 定时预览/导出清单与恢复后重定位；设计 §13.4、[Core API §8.61/§8.62](../contracts/core-api.md) |
| §14.1 媒体索引长任务（`media_index`） | 5.2B、7 | 检查点/取消/重启续跑/幂等/强制复用/工具缺失：Core `phase5_2b::media_index_subtitles_transcription_ocr_search_audition_and_version_isolation`、`media_index_cancel_resume_and_tool_missing_degrade`、`media_index_restart_resumes_from_checkpoint`、`media_index_force_reuses_active_job_and_keeps_deterministic_units`、`media_index_cancel_after_final_audio_stage_does_not_mark_done`、`rebuild_index_clears_media_derived_and_gc_covers_media_cache`；CLI `phase5_2::cli_timed_tool_missing_media_index_and_analysis_errors`；阶段 7 媒体索引完成/取消/重建与恢复后补齐；设计 §14.1、[Core API §8.63](../contracts/core-api.md) |
| §14.2 字幕、转写、画面 OCR 与内容单元 | 5.2B、7 | 侧载/内嵌字幕、转写严格响应/分段/预算/局部性、OCR 帧、版本/模型空间隔离：Core `phase5_2b::schema_v19_to_v20_preserves_analysis_and_adds_transcription`、`media_index_subtitles_transcription_ocr_search_audition_and_version_isolation`、`two_video_tracks_isolate_analysis_search_similar_and_frame_results`、`transcription_failures_local_locality_coverage_and_usage`、`transcription_long_file_segments_and_audition_limits`、`audio_offset_clip_uses_start_pts_for_audition_and_transcription`、`content_preview_timed_filters_by_unit_and_time_and_capabilities_omit_transcription_space`；MCP `phase5_2::phase5_2_timed_preview_export_audition_and_find_similar`；阶段 7 两侧对白字幕/转写命中与恢复后重跑；设计 §14.2、[Core API §8.63](../contracts/core-api.md) |
| §14.3 `content.audition` 受控试听 | 5.2B、7 | WAV 片段/上限/采样率/声道/缓存/内联或引用/ACL/错误：Core `phase5_2b::media_index_subtitles_transcription_ocr_search_audition_and_version_isolation`、`transcription_long_file_segments_and_audition_limits`、`audio_offset_clip_uses_start_pts_for_audition_and_transcription`；MCP `phase5_2::phase5_2_tool_missing_metadata_search_audition_and_timed_validation`、`phase5_2_timed_preview_export_audition_and_find_similar`；CLI `phase5_2::cli_timed_media_end_to_end_preview_export_save_as_audition_transcription`；阶段 7 试听 RIFF 头与 SHA-256 校验、恢复后重试；0.3.0 复验补充损坏/截断缓存重建（`media_index_subtitles_transcription_ocr_search_audition_and_version_isolation`）；设计 §14.3、[Core API §8.62](../contracts/core-api.md) |
| §14.4 时间定位检索、相似检索与版本隔离 | 5.2B、7 | `timed_match(s)`、带时间 `content_locations`、时间参考 `find_similar`、OCR/字段门控、当前版本隔离：Core `phase5_2b::media_index_subtitles_transcription_ocr_search_audition_and_version_isolation`、`two_video_tracks_isolate_analysis_search_similar_and_frame_results`、`content_preview_timed_filters_by_unit_and_time_and_capabilities_omit_transcription_space`；MCP `phase5_2::phase5_2_timed_preview_export_audition_and_find_similar`；CLI `phase5_2::cli_timed_media_end_to_end_preview_export_save_as_audition_transcription`；阶段 7 转写 "orchid" 与字幕 "lantern" 各两段命中、试听/恢复后重定位；设计 §14.4、[Core API §8.63](../contracts/core-api.md) |
| §14.5 隐私、局部性与降级 | 5.2B、7 | 本地提供方零外调、出域日志、工具缺失/失败不阻断基础检索、版本隔离：Core `phase5_2b::transcription_failures_local_locality_coverage_and_usage`、`media_index_cancel_resume_and_tool_missing_degrade`；阶段 5.2 记录条件跳过 `SHIORI_TEST_SKIP`；阶段 7 provider-a 外部 stub 计数与恢复后重试；真实外部模型与真实内嵌字幕/旋转/SAR/VFR 容器样本未验证（见未验证表）；设计 §14.5 |
| §15.1 类别、格式与文件包 | 5.3、7 | `asset_classes.model`、glTF/GLB/OBJ/Spine/Live2D 与二进制包报告格式、角色/相对路径/依赖闭合/预算：Core `phase5_3::gltf_glb_obj_import_preview_units_and_cache`、`spine_and_live2d_import_units_previews_and_selectors`、`model_dependencies_missing_soft_partial_paths_and_versions`、`model_bad_geometry_limits_duplicates_and_unsupported_extensions`、`model_binary_package_reports_and_opaque_unknown`（含二进制模型带贴图 fallback）、`model_duplicate_texture_basenames_resolve_by_path_and_role_ordinal`、`model_dependency_paths_are_strict_and_texture_units_search_by_path`、`spine_bone_cycle_and_atlas_region_bounds_validation`、`model_text_and_texture_budgets`；阶段 7 Spine+glTF 包导入与跨库移动；设计 §15.1、[Core API §8.59/§8.64](../contracts/core-api.md) |
| §15.2 解析器与内容定位 | 5.3、7 | 确定性解析/内容单元/定位符/依赖与警告：Core `phase5_3::gltf_glb_obj_import_preview_units_and_cache`、`spine_and_live2d_import_units_previews_and_selectors`、`model_search_content_locations_filters_facets_and_acl`、`restored_search_repairs_content_without_inspect`；CLI `phase5_3::cli_model_formats_inspect_units_preview_search_and_export_roundtrip`；阶段 7 Spine `content.inspect` 模型摘要 actions/skins；设计 §15.2、[Core API §8.59/§8.64](../contracts/core-api.md) |
| §15.3 受控预览与内置渲染器 | 5.3、7 | `shiori-model-raster`/`shiori-spine-collage`/`shiori-live2d-sheet`/`shiori-texture-thumb` 降级、选择器/缓存/禁用/失败：Core `phase5_3::model_renderer_disabled_fallback_and_readable_degradation`、`model_render_failure_keeps_authority_and_reports_failed_state`、`disabled_model_fallback_validates_selector_values`、`model_cached_primary_preview_refuses_rebuild_when_renderer_disabled`、`model_missing_textures_without_geometry_do_not_claim_fallback`、`previews_get_model_capability_reflects_disabled_renderer`、`model_content_preview_pause_and_internal_errors`；CLI `phase5_3::cli_model_renderer_disabled_fallback_and_capability_error`；MCP `phase5_3::phase5_3_model_renderer_disabled_fallback_and_capability_error`；阶段 7 Spine/glTF 预览；真实专用运行时加载未验证；设计 §15.3、[Core API §8.64](../contracts/core-api.md) |
| §15.4 检索、facet 与内容定位 | 5.3、7 | 六个模型过滤/facet、内容定位、ACL：Core `phase5_3::model_search_content_locations_filters_facets_and_acl`、`model_replace_content_texture_and_animation_versions`；CLI `phase5_3::cli_model_formats_inspect_units_preview_search_and_export_roundtrip`；MCP `phase5_3::phase5_3_model_inspect_preview_search_facets_and_acl`；阶段 7 AI 模型过滤/facet 与隐藏资产/字段过滤；设计 §15.4、[Core API §8.64](../contracts/core-api.md) |
| §15.5 换版、历史、导出、恢复与重建 | 5.3、6.1、7 | 仅换贴图/仅改动作、历史封面/原文件同版本、导出包角色/哈希、备份恢复/重建、ACL：Core `phase5_3::model_replace_content_texture_and_animation_versions`、`model_export_package_roundtrip_preserves_roles_hashes_and_preview`、`schema_v20_to_v21_migration_backup_restore_lazy_rebuild_and_index_rebuild`、`restored_search_repairs_content_without_inspect`；阶段 6.1 `phase6_1::transfer_model_package_preserves_files_and_lazy_derivations`；阶段 7 跨库移动后目标 inspect/preview 与主 Blob 哈希、恢复后重建；设计 §15.5、[Core API §8.64/§8.65](../contracts/core-api.md) |
| §16.1 库注册、选择与身份 | 6.1、7 | Hub 状态目录/原子状态/注册/探测/离线/身份校验：Hub 单元 `crates/shiori-hub/src/{state,library}.rs`（11 项）、CLI `phase6_1::hub_library_probe_cross_search_dedup_paging_and_routing`、`hub_runtime_identity_mismatch_blocks_search_routing_and_transfer`；Core `phase6_1::schema_v21_to_v22_migration_and_backup_receipt_validation`；阶段 7 双库注册、别名解析、跨库来源库卡、failover 后 probe；设计 §16.1、[Core API §8.65](../contracts/core-api.md) |
| §16.2 跨库检索与路由读取 | 6.1、7 | 按库 RRF、内容指纹去重、绑定索引代次游标、离线覆盖、路由读取：Core `phase6_1::transfer_export_import_finalize_preserves_asset_and_restores_source`、`transfer_export_reuses_verified_package_and_recovers_missing_package`；Hub 单元 `search.rs::cursor_roundtrips_and_rejects_tampering`、`rrf_ordering_uses_weighted_rank_and_deterministic_ties`；CLI `phase6_1::hub_library_probe_cross_search_dedup_paging_and_routing`、`hub_search_forwards_preview_and_frame_result_level`；阶段 7 Hub 检索排除隐藏/跨租户、移动后来源库切换；不同模型空间仅验证 RRF 合并说明（未做真实异模型召回对比）；设计 §16.2 |
| §16.3 跨库移动与中断恢复 | 6.1、7 | 自包含包/路径安全/摘要/幂等/冲突/源先接收后回收站/中断恢复/两端审计：Core `phase6_1::transfer_export_import_finalize_preserves_asset_and_restores_source`、`transfer_conflicts_placement_source_changed_and_stale_operations`、`transfer_package_reuse_detects_placement_rights_metadata_and_version_changes`、`transfer_package_path_validation_and_existing_package_conflict`、`transfer_export_cleans_created_package_on_idempotency_conflict`、`transfer_import_rejects_version_conflict_and_preserves_sparse_positions`、`transfer_export_reuses_verified_package_and_recovers_missing_package`；CLI `phase6_1::hub_transfer_plan_commit_interrupt_resume_conflicts_and_audits`、`hub_transfer_package_validation_failure_and_source_restore`、`hub_transfer_resume_skips_uncommitted_plans`、`hub_transfer_finalize_requires_verified_receipts_on_both_sides`、`hub_transfer_rechecks_source_visibility_before_export_and_finalize`、`hub_plan_rejects_package_dir_overlap_and_symlink`；阶段 7 plan/stop-after export/resume→completed、源回收站、目标可读；设计 §16.3、[Core API §8.65](../contracts/core-api.md) |
| §16.4 远程部署与受保护通信入口 | 6.2A、7 | 环回 TCP 监听/描述符/鉴权/连接上限/空闲/排空关闭/非环回显式开关：Core `phase6_2a::tcp_listeners_authentication_limits_concurrency_and_shutdown`、`tcp_connection_limit_idle_timeout_and_draining_shutdown`、`non_loopback_bind_requires_explicit_env_opt_in`；CLI `phase6_2::tenant_isolation_quota_tcp_transport_and_tenant_management`、`core_restart_preserves_tcp_listeners_and_remote_bind_opt_in`；真实跨主机/TLS 终止代理未验证（见未验证表）；设计 §16.4、[Core API §8.67](../contracts/core-api.md) |
| §16.5 多租户归属、范围与配额 | 6.2A、7 | 租户归属/ensure/stats、Hub 配额/隔离/跨租户拒绝/令牌来源不泄密：Core `phase6_2a::tenant_get_set_validation_idempotency_audit_and_backup_restore`、`tenant_ensure_is_atomic_idempotent_and_rejects_rebind`；Hub 单元 `tenant.rs`/`library.rs::registration_conflicts_reject_cross_tenant_and_cross_alias_duplicates`；CLI `phase6_2::tenant_isolation_quota_tcp_transport_and_tenant_management`、`single_tenant_restore_and_host_failover_keep_other_tenant_running`、`token_file_relative_path_is_absolutized_and_fields_match_contract`、`library_add_rejects_mismatched_data_channel_instance`、`concurrent_tenant_add_has_one_winner_and_rebind_blocks_hub_operations`、`transfer_missing_size_is_recomputed_and_resume_rechecks_quota`、`cross_tenant_duplicate_runtime_dir_is_rejected`；阶段 7 tenant-a/tenant-b 隔离、并行租户搜索/候选/导出与 `out_of_scope`；设计 §16.5、[Core API §8.66/§8.67](../contracts/core-api.md) |
| §16.6 主机接管、单租户恢复与失败场景 | 6.2A、7 | 写权释放证明、新 Core 身份/租户/schema 校验、原子注册更新、单租户恢复隔离：CLI `phase6_2::failover_requires_verified_write_ownership_release`、`single_tenant_restore_and_host_failover_keep_other_tenant_running`、`failover_accepts_an_offline_old_library`；Core 备份恢复 `phase6_2a::tenant_get_set_validation_idempotency_audit_and_backup_restore`；阶段 7 `library_failover` 切到恢复库、旧 Core 停止后 `probe` 在线且 `matches_registration=true`、检索仍经 Hub 路由且隐藏资产不泄露；设计 §16.6、[Core API §8.67](../contracts/core-api.md) |
| §16.7 独立只读检索服务 | 6.2B、7 | 快照 schema v2/字段掩码/总时限/缓存/优雅关闭、服务对照、恶意假服务、作用域/版本/截断/降级、自动同步/重建、非环回开关：Core `phase6_2b::search_service_admin_config_sync_idempotency_audit_and_backup_restore`、`search_service_matches_in_process_and_tracks_scope_and_versions`、`search_service_review_drops_out_of_scope_and_rejects_invalid_responses`、`search_service_auto_sync_corrupt_snapshot_rebuild_and_concurrency`、`shiori_search_binary_is_isolated_deterministic_and_bounded`、`search_service_parity_aliases_phrases_filenames_and_field_acl`、`search_service_large_result_truncation_falls_back_with_parity`、`search_service_rechecks_non_loopback_endpoint_at_use_and_after_restore` 与 `search_service` 单元 11 项；CLI `phase6_2::search_service_cli_config_sync_audit_and_restore_rebuild`；真实跨主机/TLS 代理未验证；设计 §16.7、[Core API §8.68](../contracts/core-api.md) |
| §17.1 事件长轮询与游标 | 6.3、7 | `events.watch` 立即/超时/唤醒/隐藏事件推进/无幽灵页/`stream_epoch`、`data.actor`/差异/权限/撤销过滤、断线重连与去重：Core `phase6_3::events_watch_long_poll_actor_and_visibility`、`events_watch_returns_when_client_disconnects`、`collaboration_end_to_end_cursor_actor_approval_export_restore_epoch`；CLI `phase6_3::events_watch_returns_times_out_and_wakes_on_other_session_writes`；桌面 `stores/events.test.ts`/`eventCursor.test.ts`；阶段 7 observer/AI 断线重连 `after_seq` 分页、epoch 0、事件类型集合、稳定空页与权威视图比对；设计 §17.1、[Core API §8.7](../contracts/core-api.md) |
| §17.2 元数据三方合并 | 6.3、7 | 基线重建/local 对比/冲突/`local`/`current`/`manual`/人工值校验/字段策略/人工值保护/`dry_run`/幂等/决定与审计事件/ACL：Core `phase6_3::metadata_merge_conflicts_choices_history_policy_and_acl`、`metadata_merge_acl_full_decisions_events_and_relaxed_replay`、`metadata_merge_restricted_field_approval_and_no_changes_policy`、`metadata_merge_validation_order_and_frame_event_field_visibility`；CLI `phase6_3::merge_metadata_conflicts_choices_dry_run_idempotency_and_acl`；桌面 `MetadataEditor`/`metadataMerge.test.ts`；阶段 7 人工草稿、冲突选择与决定记录；设计 §17.2、[Core API §8.69](../contracts/core-api.md) |
| §17.3 播放语义合并 | 6.3、7 | 历史基线/`stale_version`/规范化差异/不可变新版本/历史可读/无变化/幂等/决定与审计/ACL：Core `phase6_3::frame_structure_merge_versions_diff_audit_and_acl`；CLI `phase6_3::merge_frame_structure_dry_run_versions_stale_and_decisions`；桌面仅白名单/薄包装无帧结构合并 UI；阶段 7 人类改 FPS 24→v2、reviewer `stale_version`→以 v1 基线合并 v3、决定记录与历史版本可读；设计 §17.3、[Core API §8.69](../contracts/core-api.md) |
| §17.4 决定查询、备份恢复与事件流代次 | 6.3、7 | `admin.conflict_decisions.list` 倒序/游标/过滤/非法游标、schema v23 迁移/备份校验恢复保留决定并递增 `event_stream_epoch`、恢复后重读：Core `phase6_3::schema_v22_to_v23_migration_backup_and_conflict_decision_validation`、`collaboration_end_to_end_cursor_actor_approval_export_restore_epoch`；CLI `phase6_3::conflict_decisions_list_paginates_and_filters`；桌面 epoch 重置测试；阶段 7 恢复后 `stream_epoch>0`、旧 token 撤销、历史帧/媒体重定位与 Hub failover；设计 §17.4、[Core API §8.70](../contracts/core-api.md) |

以下条件仍未在本地 Linux 自动验收中验证；相关设计单元格以测试桩/本地替代证据标注，不以本地结果替代：

| 未验证项 | 状态 | 说明与记录位置 |
|---|---|---|
| Windows 原生构建与运行 | 未验证 | 本地仅 Linux 7.3.9 x86_64；CI 矩阵配置存在但未实跑；见[阶段 7 记录](#阶段-7-联合验收记录2026-12-24) |
| Arch 实机 makepkg/pacman 安装 | 未验证 | 打包脚本与 PKGBUILD 存在；未在 Arch 实机/实装验证完整版 |
| GitHub Actions 实跑 | 未验证 | `.github/workflows/ci.yml` 配置存在；本记录不代表 CI 结果 |
| 真实外部模型质量/计费 | 未验证 | 阶段 4.2/5.2/6.3/7 使用本地确定性 HTTP provider stub；未调用真实外部模型供应商，未评估真实质量、延迟与计费 |
| 真实专用 3D/Spine/Live2D 运行时加载 | 未验证 | 仅内置确定性渲染器与包内文件角色/路径/哈希复验；未在游戏引擎或专用运行时加载导出包；模型视觉向量/跨模态重排未单独实现 |
| 真实跨主机/TLS 终止代理 | 未验证 | 仅环回 TCP 与显式非环回开关测试；Core 不内置 TLS，跨主机需外部受保护传输，未实测真实跨主机网络/TLS 代理 |
| 发布版桌面二进制与原生 GUI 手工点击走查 | 未验证 | 前端 157 项与构建、桌面 Rust 48 项与桥接测试通过；未在真实图形桌面点击走查完整版五视图/多库/合并面板，未验证发布版桌面二进制 |
| 完整版 release profile 发布工件重建 | 未执行 | 阶段 4.1–7 后未重建 `tar.gz`/`zip`/Arch 工件 |
| 其他媒体/性能边界 | 未验证 | 真实内嵌字幕容器、旋转/SAR 容器样本、VFR 真实容器链路、不同模型空间跨库召回质量、大规模并发事件长轮询/快照/多库性能基准未单独验证；阶段 6.1/6.2/6.3 记录已有标注 |

2026-12-20 本地验收范围与结果见[阶段 3.2 实测验收记录](#阶段-32-实测验收记录)与[阶段 3.3 实测验收记录](#阶段-33-实测验收记录)；2026-12-24 完整版本地自动验收范围与结果见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)。GitHub Actions、Windows 原生、Arch 容器/实机、真实外部模型、专用运行时、真实跨主机/TLS 与原生 GUI 点击仍未验证，相关单元格不以本地结果代替。

完整交付还要逐项签收以下规划能力，记录格式、模型和部署环境的实际兼容范围。

| 实现计划 | 阶段 | 验收证据 |
|---|---|---|
| 会话候选集与 `find_similar` | 4.1 | 参考帧、候选顺序、换版与撤销后的读写结果；阶段 4.1 Core `phase4_1` 15 项、CLI `phase4_1` 3 项、MCP `phase4_1` 3 项，阶段 7 `joint_workflow_*` 复验多会话候选/捕获预览/换版 `version_changed`/人工写回，见[阶段 4.1 实测验收记录](#阶段-41-实测验收记录2026-12-23) |
| 外部、本地和混合模型 | 4.2 | 纯本地选材记录、索引切换和源版本对照；阶段 4.2 Core `phase4_2` 18 项、CLI `phase4_2` 4 项，阶段 7 `joint_workflow_*` 验证 provider-a→provider-b 切换/激活/回滚/旧新空间向量保留/权威指纹不变，见[阶段 4.2 实测验收记录](#阶段-42-实测验收记录2026-12-23) |
| 具体权利字段及访问控制 | 4.3 | 旧库补录、字段修订、独立范围和审计记录；阶段 4.3 `crates/shiori-core/tests/phase4_3.rs` 19 项、CLI/MCP `phase4_3`（2/3 项）与搜索/facet 权利过滤，阶段 7 历史资产权利种子/修订/隐藏字段/ACL 收紧后重连与恢复保留，见[阶段 4.3 实测验收记录](#阶段-43-实测验收记录2026-12-23) |
| 格式适配与内容定位 | 5.1 | 格式矩阵、正常/缺件/换版/损坏样本、工具缺失降级、内容定位搜索与受控预览；阶段 5.1 Core `phase5_1`（12 项）、CLI/MCP `phase5_1`（2/3 项）、MCP 21 工具矩阵与验收记录见[阶段 5.1 实测验收记录](#阶段-51-实测验收记录2026-12-23) |
| 多库选择与跨库移动 | 6.1 | 两端提交记录、恢复后的可用副本及身份映射；阶段 6.1 Core `phase6_1` 9 项、Hub 单元 11 项、CLI `phase6_1` 10 项覆盖库探测/离线覆盖、跨库检索/去重/分页索引代次/路由读取、plan/commit/三种中断/resume/幂等/包校验失败与重建/冲突/source_changed/源回收站恢复与两端审计，阶段 7 双库+真实 Hub 跨库移动中断恢复与 failover，桌面只读“多库”视图见[阶段 6.1 实测验收记录](#阶段-61-实测验收记录2026-12-24) |
| 多主机、远程与多租户 | 6.2 | 各租户结果清单、服务接管、单租户恢复记录；阶段 6.2 Core `phase6_2a`（5 项）、`phase6_2b`（8 项）与 `search_service` 单元（11 项）、Hub 单元（11 项）、CLI `phase6_2`（12 项）覆盖租户归属/ensure/配额/跨租户隔离、环回 TCP 与匿名 `session.open` 禁止/委托会话、failover 写权释放证明与单租户恢复、独立只读检索服务快照/字段掩码/总时限/降级/响应复核及恶意假服务、`shiori-search` 打包/冒烟，见[阶段 6.2 实测验收记录](#阶段-62-实测验收记录2026-12-24) |
| 多人实时协作 | 6.3 | 两人和两个 AI 会话的断线重连、合并与撤销记录；阶段 6.3 Core `phase6_3` 9 项（含复审补充与双人类+双 AI 端到端/恢复代次）、CLI `phase6_3` 5 项、前端 `events`/`metadataMerge` 与白名单测试、桌面元数据冲突合并面板已覆盖，阶段 7 联合流程复验 observer/AI 断线重连、`stream_epoch`、决定记录与权威视图一致；帧结构合并仅 CLI/API，见[阶段 6.3 实测验收记录](#阶段-63-实测验收记录2026-12-24) |
| 完整版联合验收 | 7 | 空环境与两代历史样本库的升级、旧任务复跑和跨媒体/多租户联合工作流报告；`crates/shiori-core/tests/phase7.rs` 5 项（`historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities`、`historical_v1_v14_library_upgrades_and_reruns_old_tasks`、`historical_migration_failure_rolls_back_and_newer_schema_exits_code_4`、`joint_workflow_fresh_environment`、`joint_workflow_upgraded_v14_environment`），记录见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24) |

## 阶段 1.3 实测验收记录

### 修复后复验

2026-12-18 至 2026-12-19 在 `codex/acceptance-1-3` 分支复验，基于 `8652cbf` 和本地 1.3 工作区。Linux 上使用真实临时库、独立 Core、CLI、stdio MCP 和本地 HTTP 测试提供方。

| 命令或任务 | 实测结果 |
|---|---|
| `cargo fmt --all -- --check`、`git diff --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `cargo test --workspace --locked` | 186 项通过，失败与忽略均为 0。Core 154 项，其中 `analysis` 37 项、`hybrid_search` 17 项。API 13 项、CLI 5 项、MCP 14 项 |
| `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 cargo clippy --target x86_64-pc-windows-gnu -p shiori-api -p shiori-core -p shiori-cli -p shiori-mcp --all-targets --locked -- -D warnings` | 四个非桌面 crate 的 Windows GNU 目标静态检查通过 |
| `SHIORI_EVAL_VERBOSE=1 cargo test -p shiori-core --test hybrid_search retrieval_evaluation_baseline_vs_hybrid --locked -- --nocapture` | 独立运行 4 次，五轮对照和新鲜度检查均通过。混合检索已知项 Top-5 为 5/5，探索式为 2/2，无解正确 1/1 |
| MCP 选材 | 冻结集与独立菱形动画各调用 `search_assets` 两次，2/2 选中当前目标版本和峰值帧。阶段 1.3 评估测试覆盖逐次调用与复现条件 |

CLI 演练固定库时钟为 02:00 UTC，日预算 1000 分、并发上限 3，每次 1 分。先导入一条两帧序列，按 `--asset-class frame_sequence` 手动预演并提交语义分析，预计和实际各 1 次。启用文本向量自动策略后再导入一张静态图，新增 1 次调用。视觉向量处于 03:00–04:00 窗口时调用数为 0，切至 01:00–03:00 后补算 3 帧。`analysis usage` 的 5 条成功记录合计 5 分，预留余额为 0。`analysis coverage` 显示语义、文本、视觉覆盖分别为 1、1、2 份资产。

### 本地纹理补充验证

另建临时库测试 37 张 PNG，涵盖灰度、16 位灰度、RGB 和带 Alpha 的纹理。帧结构、播放顺序和帧率按测试场景指定。以下结果单独统计，冻结评估集仍为 12 份合成样本。

| 场景 | 结果 |
|---|---|
| 导入与回读 | 31 张静态图和 5 份帧序列入库成功，覆盖四种帧模式。1 张 6144 × 6144 纹理超过 16,777,216 像素上限，逐项返回 `pixel_limit_exceeded`（原记录保留当时行为；2026-12-25 Core API v0.48 起总像素上限提高至 67,108,864，该纹理现可导入，见[导入大图与预览预算修复记录](#导入大图与预览预算修复2026-12-25)）。核对 109 个草稿预览帧的像素摘要，通过只读 MCP 回读的 38 个文件引用均与源文件逐字节一致。37 份原图的测试前后 SHA-256 一致 |
| 过滤与预览 | 18 张有透明像素，9 张带 Alpha 且全不透明，9 张无 Alpha。独立遍历结果与检索一致。8 条序列的 63 个播放位置逐一对照联络表与帧条，帧键、编号、时间和像素摘要相符，含倒序、重复帧和空帧 |
| 视觉补算 | 按类型预演再提交，39 个非空序列帧和 31 张静态图全部完成。重启后预演可复用 70 个单元，新增调用 0 次 |
| 两步选材 | 手册中的中文探索查询首位命中烟雾图集。追加 7 帧、12 FPS、单次播放后，仅保留符合条件的版本。资产卡和帧卡的起始、峰值、消散分别命中 `f00`、`f01`、`f06`。第 2 帧有 41,721 个可见像素，为该序列最大值。另一图集的 7 帧 24 FPS 和 8 帧 12 FPS 被正确排除 |
| 完整文件名 | 词法检索首位命中 36/36。启用视觉向量后曾降为 31/36，5 次查询将文件名中的英文词用于视觉匹配，目标跌出前五。修复后使用相同库和视觉配置复测，首位命中 36/36，查询向量和多模态重排调用均为 0 |

### 修复前的环境与命令

以下为 2026-12-18 在 `feat/v1-standalone`（`8652cbf` 加前序工作区修复）的基线记录。

- 环境：Linux 7.3.9-1-cachyos x86_64；AMD Ryzen 5 5600H（12 逻辑 CPU，约 13 GiB 内存）；`rustc 1.99.1`、`cargo 1.99.1`；Node.js v24.22.3、pnpm 12.29.0；测试为 `dev` 未优化配置；Core 为独立子进程，表格中的评估与 OCR/分析测试使用同机回环 stub provider。

| 命令 | 实测结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过（exit 0） |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（exit 0） |
| `cargo clippy -p shiori-cli -p shiori-api --all-targets --locked -- -D warnings` | 通过（exit 0） |
| `cargo test --workspace --locked` | 181 passed，0 failed，0 ignored，耗时 48s |
| `cargo test -p shiori-cli --locked` | 5 passed，0 failed；新增文本输出断言覆盖会话、导入计划与预览枚举/背景的 snake_case 稳定名称 |
| `SHIORI_EVAL_VERBOSE=1 cargo test -p shiori-core --test hybrid_search retrieval_evaluation_baseline_vs_hybrid --locked -- --nocapture` | 1 passed，0 failed，测试耗时 5.61s；稳定指标与阶段 1.3 评估记录一致（见下） |
| `pnpm --dir apps/desktop build` | 通过（`vue-tsc --noEmit` 与 Vite 构建成功） |
| `pnpm --dir apps/desktop tauri build --debug --no-bundle` | 通过，产出 `target/debug/shiori-desktop` |
| `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 cargo clippy -p shiori-core -p shiori-cli -p shiori-mcp -p shiori-api --all-targets --target x86_64-pc-windows-gnu --locked -- -D warnings` | 通过（exit 0）：四个非桌面 crate 的 Windows GNU 目标静态 Clippy 通过 |
| `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu --locked -- -D warnings` | 未通过（exit 101）：`apps/desktop/src-tauri` 构建脚本的 `tauri-winres` 缺少 `x86_64-w64-mingw32-windres`（未设置 `LIBSQLITE3_SYS_USE_PKG_CONFIG=1` 时 `libsqlite3-sys` 也因缺少 `x86_64-w64-mingw32-gcc` 失败）；完整 workspace/桌面 Tauri Windows 构建未验证，原生 Windows 运行测试未执行 |
| `git diff --check` | 通过（exit 0） |

`cargo test --workspace --locked` 的 181 项分布：`shiori-core` 149 项（单元测试 11；`analysis` 36、`frame_modes` 9、`hybrid_search` 13、`import_preview` 12、`runtime` 9、`samples` 5、`search` 13、`search_1_3c_regression` 7、`semantic_long` 2、`storage` 32），`shiori-api` 13 项，`shiori-cli` 5 项，`shiori-mcp` 14 项；doc-tests 0 项。

### 已实现能力与关键证据

| 能力 | 证据 | 实测/说明 |
|---|---|---|
| 1.3a 帧模式与基线夹具摘要 | [`crates/shiori-core/tests/frame_modes.rs`](../../crates/shiori-core/tests/frame_modes.rs)、[`crates/shiori-core/tests/import_preview.rs`](../../crates/shiori-core/tests/import_preview.rs)、[`crates/shiori-core/tests/fixtures/eval_queries.json`](../../crates/shiori-core/tests/fixtures/eval_queries.json) | 9 项帧模式与 12 项导入/预览测试通过；评估夹具 version 1 冻结每份样本的 `source_sha256`、字节数、尺寸、整图像素哈希及逐帧 `key/rect/empty/pixel_sha256`，评估测试对生成文件、规范化 FrameMap 与 Core 权威 Version 三处交叉核对 |
| 1.3b 分析调度、预算、覆盖率与恢复 | [`crates/shiori-core/tests/analysis.rs`](../../crates/shiori-core/tests/analysis.rs)（37 项）、[`crates/shiori-cli/tests/analysis.rs`](../../crates/shiori-cli/tests/analysis.rs)（2 项）；Core API 契约 v0.17 §7.6、§8.20–§8.23 | 覆盖按类型和选中资产预演、三种调度策略、预算与全局并发预留结算、重启恢复、失败重试、provider 切换、任务终态、恶意 HTTP 降级（`malicious_provider_http_responses_degrade_search_without_panic`）与启动恢复先于接收请求（`startup_recovery_completes_before_accepting_requests`）；CLI 文本输出覆盖语义部分覆盖 |
| 1.3b 索引消费暂停与分析派发解耦 | `admin.maintenance.pause_index`/`resume_index`、CLI `shiori maintenance pause-index`/`resume-index`；`crates/shiori-core/tests/analysis.rs::pause_index_keeps_analysis_running_and_defers_index_rebuild`、`auto_queued_units_follow_switched_scheduled_policy`、`scheduled_queued_units_follow_switched_auto_policy`；CLI 分析测试中的维护命令调用；Core API 契约 v0.17 §8.6/§7.6 | 仅暂停 outbox/索引/预览派生消费，分析派发与读时查询向量继续；`server.info.derived_paused` 仍只反映完整派生暂停，搜索结果卡 `processing.derived_paused` 反映合并暂停状态 |
| 1.3c 查询理解、多序列视觉、低置信度与帧级结果 | [`crates/shiori-core/tests/search_1_3c_regression.rs`](../../crates/shiori-core/tests/search_1_3c_regression.rs)（7 项）、`hybrid_search.rs` 回归用例、[`crates/shiori-core/tests/search.rs`](../../crates/shiori-core/tests/search.rs) | 7 项 1.3c 回归覆盖 tag 语法遮蔽、尺寸短语与 ASCII 关键词最长匹配/词边界、源图与单元格尺寸短语任意顺序、`once` 短语遮蔽、低置信度建议保留硬约束、多序列视觉候选仅限匹配序列帧；另覆盖单字中文/软意图、游标先于付费查询向量校验、帧级视觉 Top-K 截断、维度不匹配说明、语义/别名漂移重建、预览模式编号一致、帧级结果排除确认空帧 |
| 1.3c 五轮评估与新鲜度验收 | `hybrid_search.rs::retrieval_evaluation_baseline_vs_hybrid`、`hybrid_preview_modes_share_card_order_and_numbering` | 词法基线 Top-5 为 8/13，加入图文向量后为 13/13，Recall@5 为 1.000，MRR 为 1.000，nDCG@5 为 0.988。硬约束违反与泄露均为 0。五轮查询向量 91 次，含新鲜度共 99 次，另有多模态重排 11 次。暂停索引期间验证换版、回收站、会话变化、历史版本与预览，恢复后检查索引代次与 outbox |
| 画面文字 OCR 任务与 schema v10 | `crates/shiori-core/tests/analysis.rs` 的 5 项 OCR 测试；[`crates/shiori-core/tests/storage.rs`](../../crates/shiori-core/tests/storage.rs) 的 3 项 v9→v10 迁移测试；Core API 契约 v0.17 §7.6/§8.20/§8.23 | OCR 任务协议/存储/覆盖率、响应校验与不可信文本、预算用量审计与出域日志、文本向量输入与视觉向量复用、词法索引范围/版本/回收站/会话均通过；迁移保留既有行、失败回滚并保留备份、迁移后重建搜索文档 |
| 长序列语义分段与部分覆盖 | [`crates/shiori-core/tests/semantic_long.rs`](../../crates/shiori-core/tests/semantic_long.rs)（2 项）、`crates/shiori-cli/tests/analysis.rs::cli_semantic_partial_coverage_text_output`；Core API 契约 v0.17 §7.6/§8.14/§8.23 | 验证代表帧优先分段、跨预算/重启复用已完成分段、分段输入摘要与响应 `frames_seen` 校验、部分覆盖聚合建议、`semantic_partial_sequences`/`semantic_partial` 与 CLI 文本输出；schema 仍为 v10（复用既有分析列） |
| 契约与文档同步 | Core API v0.17（schema v10）、MCP v0.12、设计书 v0.11、实现计划 v0.10、本记录 v0.6、检索报告 v0.2 | Core API §8.14、§8.20、§8.22–§8.24 记录检索与分析行为，MCP §3.1 的 `search_assets` 返回编号和命中证据 |

### 缺陷修复证据

| 修复项 | 回归证据 |
|---|---|
| 1.3c 查询解析边界（约束短语与标签遮蔽、最长匹配、ASCII 词边界、单次播放短语、尺寸顺序） | `search_1_3c_regression.rs` 的 `tag_syntax_is_masked_before_constraint_parsing`、`dimension_phrases_use_longest_char_masked_keywords`、`combined_source_and_cell_dimensions_parse_in_any_order`、`ascii_constraint_keywords_require_word_boundaries_and_longest_match`、`once_play_phrase_is_masked_with_longest_match` |
| 1.3c 低置信度建议与硬约束保持 | `search_1_3c_regression.rs::low_confidence_suggestions_are_evidence_based_and_keep_hard_constraints`、`hybrid_search.rs::hybrid_no_result_suggestions_and_explicit_override_echo`、`single_cjk_query_soft_intent_and_structured_guard` |
| 1.3c 多序列视觉路径隔离与帧级边界 | `search_1_3c_regression.rs::visual_route_is_restricted_to_matched_sequence_frames`、`hybrid_search.rs::frame_level_visual_route_truncates_strictly_to_top_k`、`search.rs::frame_level_search_excludes_confirmed_empty_slots` |
| 1.3a 基线摘要、夹具冻结与三处交叉校验 | `eval_queries.json` version 1 冻结摘要；`hybrid_search.rs::retrieval_evaluation_baseline_vs_hybrid`（冻结样本、夹具交叉校验与实测环境见测试断言与阶段 1.3 记录） |
| 1.3b 索引消费暂停解耦、时间窗策略切换、启动恢复与 HTTP 防护 | `analysis.rs::pause_index_keeps_analysis_running_and_defers_index_rebuild`、`auto_queued_units_follow_switched_scheduled_policy`、`scheduled_queued_units_follow_switched_auto_policy`、`startup_recovery_completes_before_accepting_requests`、`malicious_provider_http_responses_degrade_search_without_panic`；CLI 分析测试与 Core API v0.13 变更记录 |
| OCR 协议、词法定位、覆盖率与迁移 | `analysis.rs::ocr_batch_protocol_storage_and_coverage`、`ocr_response_validation_retry_and_untrusted_text`、`ocr_budget_usage_audit_and_outbound_log`、`ocr_text_embedding_input_and_visual_vector_reuse`、`ocr_lexical_search_index_scope_versions_trash_and_sessions`；`storage.rs` 的 `schema_v9_ocr_policies_migrate_to_v10_preserving_rows_and_backup`、`failed_schema_v9_to_v10_migration_rolls_back_and_keeps_backup`、`schema_v9_to_v10_migration_marks_search_rebuild_before_worker_runs` |
| 长序列语义分段与部分覆盖 | `semantic_long.rs::long_sequence_semantic_segments_budget_restart_and_search`、`semantic_frames_seen_validation_and_partial_coverage`；`shiori-cli/tests/analysis.rs::cli_semantic_partial_coverage_text_output`；Core API v0.15 变更记录 |
| 按类型提交的范围、空集合和输入变化 | `analysis.rs::manual_semantic_batch_and_coverage_smoke`、`batch_coverage_tracks_empty_scopes_imports_and_changed_inputs`、`batch_submit_idempotency_records_covered_active_jobs` 验证空范围计零、导入和改文后重新补算、相同请求复用与幂等重放 |
| 完整主文件名查找 | `hybrid_search.rs::full_filename_lookup_preserves_spelling_filters_and_budget` 验证原始拼写、大小写、下划线与连字符、名称中的约束词、显式过滤、帧级结果、分页和调用量 |
| 序列方向、预览编号、分段峰值与 OCR 证据 | `frame_modes.rs::same_frame_map_sequences_reverse_and_interleaved_are_independent` 验证倒序 `f06` 对应预览第 1 帧。`semantic_long.rs` 验证 256 帧序列中的 `f128`。`analysis.rs::ocr_lexical_search_index_scope_versions_trash_and_sessions` 核对帧级文字证据 |
| 检索期间的撤销和删除、视觉去重、多模态重排 | `hybrid_search.rs` 中的 `search_rechecks_session_and_catalog_after_query_embedding`、`visual_duplicates_collapse_before_paging_and_preserve_playback_variants` 和 `multimodal_rerank_checks_shortlist_budget_and_output` |
| 五轮评估指标与新鲜度 | `hybrid_search.rs::retrieval_evaluation_baseline_vs_hybrid` 与 `hybrid_preview_modes_share_card_order_and_numbering` |
| CLI 文本输出枚举稳定名称 | `crates/shiori-cli/src/main.rs` 的本地 snake_case 映射；`lifecycle.rs::cli_lifecycle_detach_status_sessions_and_restart`、`import_preview.rs::cli_import_plan_preview_commit_job_e2e`、`analysis.rs` 与 `search.rs` 文本输出断言。会话 tier/status、导入计划 `BatchStatus`/asset_class/预览 kind、预览清单 kind/background 及搜索/分析/任务枚举文本均输出稳定 snake_case（如 `read_only`、`active`、`frame_sequence`、`contact_sheet`、`slot_overlay`、`checkerboard`），不再使用 `Debug` 名称；JSON 输出与字段名不变 |

### 实测范围与待验证项

- **检索质量**受样本和提供方限制。12 份冻结样本的 14 条查询中，混合检索的第 4、5 名共出现 9 个偏离颜色、方向或位置意图的候选。6 份独立保留样本只复测了一项两步选材任务。真实模型的排序、OCR、长序列语义质量、延迟和计费待验证。
- **调用成本**已记录卡片文本、图片数、传输字节、文本 token 估算、工具耗时、超时和重试。完整客户端决策耗时、图片 token 和实际账单仍待测量。
- **跨平台验证**完成了 Linux 工作区测试和四个非桌面 crate 的 Windows GNU 目标静态检查。本机缺少 `x86_64-w64-mingw32-windres`，完整 Windows 桌面构建和原生运行待验证。Arch 打包沿用既有流程，复验范围为阶段 1.3。
- **后续交付（历史状态）**：阶段 1.3 验收时 MCP 提供 6 个只读工具，Tauri 窗口为 Hello world。元数据写工具、监督界面、内容交付及发布签收已由阶段 2、3.1、3.2、3.3 实现（见后文各阶段记录）；完整版见阶段 4 及以后。

## 阶段 2 实测验收记录

2026-12-19 在 `feat/v1-standalone` 分支工作区用真实临时库、独立 Core、CLI、stdio MCP、桌面端开发态浏览器桥接与本地 HTTP 测试提供方验证。库格式为 schema v11，桌面端通过 Core 管理通道调用全部方法。

| 命令或任务 | 实测结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 cargo clippy --target x86_64-pc-windows-gnu -p shiori-api -p shiori-core -p shiori-cli -p shiori-mcp --all-targets --locked -- -D warnings` | 四个非桌面 crate 的 Windows GNU 目标静态检查通过 |
| `cargo test --workspace --locked` | 211 项通过，失败与忽略均为 0：`shiori-api` 26、`shiori-cli` 6、`shiori-core` 160、`shiori-mcp` 19；`metadata_stage2` 6 项、`metadata_admin`（CLI）1 项、MCP 元数据工具 5 项 |
| `pnpm --dir apps/desktop test` | 31 项通过（事件游标、元数据差异、白名单一致性、传输与桥接参数） |
| `pnpm --dir apps/desktop build`、`pnpm --dir apps/desktop tauri build --debug --no-bundle` | 前端类型检查与 Vite 构建通过；Tauri debug 二进制构建成功（`target/debug/shiori-desktop`） |
| 桌面端真实 Core 点击验证 | 以 CLI 建库导入 3 份样本，启动独立 Core 与开发态浏览器桥接：连接状态页显示 schema 11；整理页按“向上爆发”检索、打开 7 帧联络表预览与字段/来源/复核/策略表；编辑表单以“仅补缺失”预演后正式提交描述与系列（修订 1→2，来源管理员）；集合页创建“特效”；活动与审计页显示事件流；分析进度页按集合限定显示覆盖率与批次预演；管理设置的字段策略页列出 10 个字段及开放策略 |
| 桌面端实测范围 | 桌面验证使用 Vite 开发服务器经回环桥接同一管理通道，未在原生 Tauri 窗口内执行点击；原生窗口构建通过。Windows 原生运行未执行 |

### 已实现能力与关键证据

| 能力 | 证据 | 实测/说明 |
|---|---|---|
| 元数据补丁、仅补缺失、人工值保护、关系与原子批次 | `metadata_stage2.rs::metadata_update_fill_missing_protection_tags_relations_and_atomic`、`crates/shiori-core/tests/storage.rs` 既有元数据回归；Core API v0.18 §8.11 | 验证导入标签归一化与复核缺省、人工写入已被复核、AI 覆盖人工描述返回 `human_value_protected`、`fill_missing` 跳过已有人工值并报告 `skipped_fields`、标签冲突与关系增删/种类/自引用/目标缺失错误、字段策略 `field_restricted`、原子批次整批回滚、逐项只读字段 `field_not_writable` |
| 元数据回退与复核 | `metadata_stage2.rs::metadata_revert_and_review_lifecycle`；Core API v0.18 §8.25–§8.26 | 验证按历史修订重建字段、只回退指定字段、`to_revision` 与字段名校验、幂等重放、AI 复核返回 `review_requires_human`、人类复核保持修订号并写入 `reviewed_at`/`reviewer_id`、缺失字段与请求级不可复核字段错误、回退同样受人工值保护 |
| 字段策略、受控词表、任务列表与审计读取 | `metadata_stage2.rs::field_policies_controlled_terms_jobs_list_and_audit_read`；Core API v0.18 §8.19、§8.27、§8.30–§8.31 | 验证默认策略顺序与开放状态、受限策略幂等与 `allowed_kinds` 校验、词表别名归一化/冲突/重建标记、`jobs.list` 游标绑定与 limit 校验、会话任务可见性隔离、`admin.audit.read` 资产/会话/命令/结果过滤与分页、审计读取自身记录但不复制内容 |
| 集合、键集翻页、扩展 facet 与集合范围 | `metadata_stage2.rs::collections_membership_revisions_filters_and_keyset_paging`；Core API v0.18 §8.14–§8.15、§8.23、§8.28 | 验证集合创建/重名冲突/幂等、成员去重、成员变化推进资产修订与历史 `collections`、回收站成员计数与移除规则、改名修订前置、删除清理成员、原子批次中止与审计详情；`search` 按集合+系列过滤与卡片 `series`；`facets` series/collection/completeness 计数与别名；缺失字段翻页在首项补齐后沿原游标继续不遗漏且两种游标不可混用；覆盖率与批次预演按集合限定及选择器互斥 |
| 标签自动晋升、机器建议、复核、回滚与换版失效 | `metadata_stage2.rs::tag_promotion_suggestions_review_revert_and_invalidation`；Core API v0.18 §8.10、§8.29 | 用本地 HTTP stub 提供方完成语义分析结算：仅受控标签自动晋升并记录批次/来源/版本/策略、`assets.get` `include_suggestions` 返回有效建议与来源、复核保留晋升信息；显式重写标签后换版保留标签并退役旧记录，未重写素材换版自动移除并写失效来源；按批回滚 dry_run/正式执行/未知批次；审计与事件写入 |
| schema v11 迁移 | `metadata_stage2.rs::schema_v10_migrates_to_v11_with_default_policies_and_backup`、`crates/shiori-core/tests/storage.rs` 迁移回归 | 从 schema v10 库启动时创建 `migration-v10-to-v11-*` 备份并迁移：10 个字段策略默认开放、标签晋升策略默认关闭 0.8、既有元数据保留、集合为空 |
| MCP 写工具与档位裁剪 | `crates/shiori-mcp/tests/metadata_tools.rs`（5 项）、`tools.rs`、`stdio.rs`、`end_to_end.rs`；MCP 契约 v0.13 §2.2–§2.3、§3.7–§3.8 | 验证 read_only 6 工具 / metadata_write 8 工具、`tools/list_changed`、未知工具检查顺序与撤销会话、schema 与幂等键校验、`update_metadata`/`update_collections` 结果文本与原子错误、`update_metadata` 同时覆盖修改与回退映射 |
| CLI 元数据与管理命令 | `crates/shiori-cli/tests/metadata_admin.rs`、`import_preview.rs`、`analysis.rs`、`search.rs` | 新增 `metadata update/revert/review`、`collection`、`field-policy`、`tag-promotion`、`controlled-terms`、`audit read`、`job list`，并扩展搜索/分析批次/覆盖率的集合与系列参数；JSON 与文本输出走真实临时 Core |
| 桌面端监督界面 | `apps/desktop/src`（8 个视图、元数据编辑器、预览面板、集合/策略/词表/晋升/提供方设置、事件游标）与 `src-tauri/src/lib.rs`、`vite.config.ts`；`pnpm --dir apps/desktop test` | Tauri 桥接只暴露白名单管理方法，前端不复制领域规则；单元测试核对 Rust 白名单与前端列表逐项一致，并验证事件游标缺口重读、补丁差异（含标签增删与关系）及传输错误归一化；真实 Core 点击验证见上表 |

### 实测范围与待验证项

- **跨平台**：Linux 工作区测试、clippy 与 Tauri 构建通过；Windows 原生执行未进行。
- **桌面原生窗口**：Tauri debug 二进制构建通过；点击验证经由开发态浏览器桥接同一 Core 管理通道完成，原生窗口内的 WebView 点击与平台文件对话框待后续发布阶段复验。
- **模型质量**：标签晋升与机器建议验证使用本地确定性 stub 提供方；真实模型的描述质量、晋升阈值与成本未在本记录测量。
- **后续交付（历史状态）**：阶段 2 验收时 MCP 提供 8 个工具（6 只读 + 2 元数据写）。内容写工具、导出、审批、备份恢复与单机发布已由阶段 3.1–3.3 实现（见后续记录）；完整版见阶段 4 及以后。

## 阶段 3.1 实测验收记录

2026-12-19 在 `feat/v1-standalone` 分支工作区用真实临时库、独立 Core、CLI、stdio MCP、桌面端开发态浏览器桥接与合成 PNG 验证。库格式为 schema v12（新增受控上传会话与 `trashed_at_epoch`），Core API 契约 v0.19、MCP 契约 v0.14、设计书 v0.13。

| 命令或任务 | 实测结果 |
|---|---|
| `cargo fmt --all -- --check`、`git diff --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 cargo clippy --target x86_64-pc-windows-gnu -p shiori-api -p shiori-core -p shiori-cli -p shiori-mcp --all-targets --locked -- -D warnings` | 四个非桌面 crate 的 Windows GNU 目标静态检查通过 |
| `cargo test --workspace --locked` | 236 项通过，失败与忽略均为 0：`shiori-api` 27、`shiori-core` 174（含 `content_stage3` 14）、`shiori-cli` 9（含 `content` 3）、`shiori-mcp` 26（含 `content_tools` 7）；`content_stage3` 覆盖上传/导入预演、切分检测、替换与帧结构版本、位置冲突、暂停索引下的删除/恢复、保留期/GC 共享 Blob、历史版本恢复与 v11→v12 迁移 |
| `pnpm --dir apps/desktop test` | 46 项通过（新增帧结构表单/空槽/帧 JSON/播放时间轴、导入清单与预览选项、白名单与权限测试） |
| `pnpm --dir apps/desktop build`、`pnpm --dir apps/desktop tauri build --debug --no-bundle` | 前端类型检查与 Vite 构建通过；Tauri debug 二进制构建成功（`target/debug/shiori-desktop`） |
| 桌面端真实 Core 点击验证（开发态浏览器桥接） | 启动独立 Core（schema 12）并授权合成样本根；打开“导入与切分”视图，选择根与源文件，手动修正网格为 4×2 / 32×32 / `empty_keys=[f07]` / 7 帧 12 FPS 序列，切换深色背景重新预演：得到槽位图 168×120（8 槽含空槽 f07）与帧条 288×64（7 帧），两张草稿预览图像实际加载尺寸一致；播放控件显示总时长 583 ms 与当前帧；提交导入后任务成功 1/1 并返回新资产 ID。自动检测对稀疏不透明合成图的回退为 `single` 候选，与契约回退一致 |
| 桌面端实测范围 | 点击验证经 Vite 开发态回环桥接同一 Core 管理通道完成，未在原生 Tauri 窗口内执行点击；原生窗口构建通过。Windows 原生运行未执行 |

### 已实现能力与关键证据

| 能力 | 证据 | 实测/说明 |
|---|---|---|
| 受控上传会话与导入预演 | `crates/shiori-core/tests/content_stage3.rs` 的 `upload_session_create_put_seal_cancel_list_and_errors`、`upload_import_plan_commit_preview_options_and_placement`、`upload_expiry_cleanup_and_cancel_staging`；`crates/shiori-mcp/tests/content_tools.rs::import_assets_plan_commit_draft_and_upload_flows`；`crates/shiori-cli/tests/content.rs`；Core API v0.19 §8.8–8.9、§8.36 | 绑定会话与目标位置、分块追加/偏移冲突/遍历拒绝/封存哈希/取消或过期清理、导入预演底色与列数、混合格式逐项结果、上传一次性消耗、幂等重试返回同一任务；提交阶段再次检查位置冲突（`import_commit_rechecks_placement_conflicts_between_batch_items`） |
| 切分检测与切分确认界面 | `crates/shiori-core/src/detect.rs`；`content_stage3.rs` 的 `detect_sample_a_alpha_grid_and_single_fallback`、`detect_atlas_description_and_synthetic_grids`、`detect_via_upload_session_and_atlas_rotated_trimmed`、`detect_uneven_margins_non_divisible_rows_hold_and_premultiplied`；`apps/desktop/src/views/ImportView.vue`、`DraftPreviewPanel.vue`、`core/frameStructure.test.ts`、`core/import.test.ts` | 同级图集描述（Aseprite/TexturePacker JSON）优先，透明投影/间隙/周期性候选（Sample A 得 4×2 origin [0,0] cell [64,64] gap [0,0] `f07` 空槽）与 `single` 回退；回归图覆盖不等边距、不可整除、方向行、末尾保持帧、预乘 Alpha；界面支持模式/网格/显式帧/序列修正、三种底色重新预演、帧号/边界/空槽/旋转/裁边/pivot/像素摘要表与播放模拟 |
| 替换内容与帧结构版本 | `content_stage3.rs::replace_content_upload_and_reuse_frame_structure`、`set_frame_structure_diff_versions_acceptance_and_tag_invalidation`；`content_tools.rs` 对应两项；Core API v0.19 §8.12、§8.33、§8.35 | 替换支持导入根与上传来源、`dry_run`、`reuse_frame_structure` 逐帧校验、旧版本预览仍按版本读取；只改 FPS 也生成 `structure_update` 新版本并复用同一 Blob；两会话场景：第二会话改帧结构后第一会话以旧 `expected_version` 写入返回 `stale_version` 与当前版本，历史版本帧仍可读取；`restore_version` 创建新的 `restore` 版本且原历史保留 |
| 位置移动与生命周期 | `content_stage3.rs::move_assets_placement_uniqueness_conflicts_and_events`、`lifecycle_restore_with_index_paused_placement_conflict_and_purge_markers`；`content_tools.rs` 的移动与删除/恢复测试 | 非根路径唯一、根可共享、嵌套路径隐式存在、`expected_placement` 冲突、批量部分结果、事件 `asset.moved` 与审计；暂停索引消费后移入回收站立即从检索消失，旧预览仍按 ID 可读；恢复检查位置冲突并支持指定新位置，已清除条目返回 `not_found`/`asset_purged` |
| 回收站保留期与 GC | `crates/shiori-core/src/retention.rs`、`maintenance.rs`；`content_stage3.rs::retention_clock_expiry_shared_blob_worker_and_admin_controls`、`schema_v11_migrates_to_v12_with_backup_and_backfill` | 可控时钟覆盖删除后第 6 天保留、第 7 天到期由保留任务清除、到期后重启清除；共享 Blob 在 A 清除后 B 仍可读、最后引用释放且满足条件后才回收；管理员调整期限重算截止时间、相同值幂等、提前清除活跃/已清除资产、审计与事件；v11→v12 备份迁移与字段回填 |
| MCP 内容工具与档位矩阵 | `crates/shiori-mcp/src/schema.rs`、`tools.rs`；`tests/content_tools.rs`（7 项）；MCP 契约 v0.14 §2.2–2.3、§3.9–3.14 | 14 个工具按档位可见为 6/8/14；`import_assets`（预演/直接提交/草稿提交/上传）、`replace_asset_content`、`set_frame_structure`、`move_assets`、`delete_assets`、`restore_assets` 的参数校验、逐项结果、幂等、冲突与撤销会话优先级；旧列表隐藏工具调用仍由 Core 拒绝 |
| CLI 内容与管理命令 | `crates/shiori-cli/src/main.rs`；`tests/content.rs`（3 项） | `upload create/list/put/seal/cancel`（分块与派生幂等键）、`import plan --upload-id/--preview-background/--preview-columns`、`asset get/detect/replace-content/set-frame-structure/restore-version/move/trash/restore`、`retention get/set/purge`，JSON 与稳定 snake_case 文本输出走真实临时 Core |
| 契约与文档同步 | Core API v0.19、MCP v0.14、设计书 v0.13、实现计划 v0.13、本记录 v0.8 | 新增 schema v12、上传会话、保留策略、检测/帧结构/位置/版本恢复与 6 个 MCP 工具契约，并同步实现、测试与状态说明 |

### 实测范围与待验证项

- **跨平台**：Linux 工作区测试、clippy、桌面前端构建与 Tauri debug 构建通过；Windows 原生执行未进行，仅完成四个非桌面 crate 的 Windows GNU 目标静态检查。
- **桌面原生窗口**：Tauri debug 二进制构建通过；导入/切分与内容操作验证经开发态浏览器桥接完成，原生 WebView 点击和平台文件对话框待发布阶段复验；受控上传的文件写入通过 CLI/管理通道验证，桌面端未提供上传文件选择。
- **检测质量**：回归图为合成 PNG；真实复杂图集、外部引擎描述格式与真实项目的切分准确率待后续格式适配阶段扩展验证。
- **后续交付（历史状态）**：阶段 3.1 验收时 MCP 提供 14 个工具（6 只读 + 2 元数据写 + 6 内容写）。受控导出 `export_assets`、审批、备份恢复、单机发布与安装复验已由阶段 3.2–3.3 实现（见下节）；至阶段 3.3 MCP 提供 15 个工具（6 只读 + 2 元数据写 + 7 内容/交付工具），阶段 4.1 起为 19 个工具（11 个只读 + 2 个元数据写 + 6 个内容写），阶段 4.3 起为 20 个工具（12 个只读 + 2 个元数据写 + 6 个内容写）。阶段 4.2 及以后见后续记录。

## 阶段 2 与 3.1 验收缺陷修复记录（6 项）

2026-12-19 修复验收报告复现的 4 个后端问题（库格式 schema v13，Core API 契约 v0.20、MCP 契约 v0.15、设计书 v0.14、实现计划 v0.14），以及 2 个桌面端问题（提交 `ed64b1f`：切分逐帧播放舞台与部分失败重试入口）。6 项修复在 2026-12-20 本地最终验收中随工作区全量测试与 E2E 脚本复验通过：`cargo test --workspace --locked` 307 项通过，`pnpm --dir apps/desktop test` 87 项通过，`regressions.py` 输出 `ALL_REGRESSIONS_OK`（见[阶段 3.2 实测验收记录](#阶段-32-实测验收记录)）。

| 修复项 | 行为与证据 |
|---|---|
| 换版失效基于旧版本的 AI 描述 | `content_stage3.rs::version_change_invalidates_stale_ai_fields_and_keeps_human_values`：`set_frame_structure`（只改 FPS）、`replace_content`、`restore_version` 均清除基于旧版本的 AI 描述性字段并写新修订（`policy = "version_invalidate"`）；旧描述不再命中新版检索，覆盖率、缺失判断与 `fill_missing` 预演/补写按失效后的权威值工作，历史与审计保留；人工描述的资产级值跨版本保留。E2E `regressions.py` 的 `reg1-fps-invalidation`、`reg1-replace-invalidation`、`reg1-human-preserved` 复验通过 |
| 同版本多批标签晋升归属与回滚 | `metadata_stage2.rs::tag_promotion_multi_batch_ownership_rollback_and_invalidation`：逐标签记录引入批次，同版本两批晋升可分别按任意顺序回滚、换版全部失效；显式重写接管的标签跨版本保留；单批回滚幂等、已回滚批次与未知批次行为明确；`schema_v12_migrates_to_v13_with_tag_ownership_backfill` 验证 v12→v13 迁移前备份、单事务回填与迁移后失效。E2E `regressions.py` 的 `reg2-version-invalidation`、`reg2-rollback`、`reg2-rewrite-protection` 通过 |
| 批量预演顺序一致 | `content_stage3.rs::batch_dry_run_simulates_sequential_state_changes`：`assets.move` 同路径冲突、`assets.restore` 目标/原位置占用冲突、`assets.update_metadata` 同资产同修订顺序冲突在 `dry_run` 中与正式提交逐项一致且不提交虚拟状态；正常移动/元数据/集合批次预演与正式一致。E2E `regressions.py` 的 `reg3-dry-run` 通过 |
| 直接导入保留预检失败 | `content_stage3.rs::upload_import_plan_commit_preview_options_and_placement`、`crates/shiori-mcp/tests/content_tools.rs::import_assets_direct_mixed_upload_preserves_precheck_failures_and_replay`、`crates/shiori-cli/tests/content.rs::cli_mixed_direct_import_preserves_precheck_failures_and_replay`：混合上传直接提交任务终态 `partial`，逐项按原索引列出 `unsupported_type` 等预检失败与成功资产，计数/进度包含全部清单项，重试同幂等键复用同一任务。E2E `regressions.py` 的 `reg4-mixed-upload`（`items=[[0,false,"unsupported_type"],[1,true,null]]`、`replay_same_job=true`）通过 |
| 桌面切分逐帧播放舞台 | `apps/desktop/src/core/playbackStage.ts`、`apps/desktop/src/components/PlaybackStage.vue`、`apps/desktop/src/views/ImportView.vue`：按播放位置从帧条裁切当前帧的 `preview_rect`（不重采样源像素、保持宽高比缩放），无帧条时回退槽位图，循环序列按总时长取模，非法总时长返回 0；`apps/desktop/src/core/playbackStage.test.ts` 5 项通过（`stageCropForFrame...`、`stageSceneForPosition...`、`resolveStageFrame...`、`stage display scaling...`、`playbackProgress...`）；包含在 `pnpm --dir apps/desktop test` 87 项通过结果中；E2E 脚本 `reg5-frontend-source` 仅作源码条件断言，原生 GUI 点击未验证 |
| 桌面部分失败分析重试入口 | `apps/desktop/src/core/analysis.ts`、`apps/desktop/src/views/AnalysisView.vue`：`hasRetryableFailures` 同时检查 `failed_assets`、`units_failed` 与 `units_unknown`，部分完成但无失败单元（仅有等待/待处理项）时不启用快速重试，提示区分“仅重试部分完成资产中的失败项”与整体失败；`apps/desktop/src/core/analysis.test.ts` 3 项通过（disabled for partial without failed units、enabled by failed assets or failed units、retry hint naming details），包含在 87 项中 |

## 阶段 3.2 实测验收记录

2026-12-20 在 `feat/v1-standalone` 分支（HEAD `a27acb4`，工作区仅验收文档更新）完成本地最终验收。使用真实临时库、独立 Core/CLI、stdio 与回环 HTTP MCP、桌面构建与本地回环确定性测试 provider；库格式 schema v14。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS，12 逻辑 CPU，约 13 GiB 内存）；`rustc 1.99.1`、`cargo 1.99.1`、Node.js v24.22.3、pnpm 12.29.0。契约：[Core API v0.23](../contracts/core-api.md)、[MCP v0.17](../contracts/mcp.md)、[设计书 v0.15](../DESIGN.md)、[实现与交付计划 v0.17](../IMPLEMENTATION.md)。

| 命令或任务 | 实测结果 |
|---|---|
| `cargo fmt --all -- --check`、`git diff --check` | 通过（exit 0） |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（exit 0） |
| `cargo test --workspace --locked` | 307 项通过，0 failed，0 ignored：`shiori-api` 27（`contract_examples.rs`）、`shiori-cli` 18（单元 1；`analysis` 2、`approval` 1、`content` 4、`delivery` 2、`import_preview` 1、`lifecycle` 1、`metadata_admin` 1、`ops` 4、`search` 1）、`shiori-core` 216（单元 15；`analysis` 37、`approvals` 9、`content_stage3` 16、`export_delivery` 7、`frame_modes` 9、`hybrid_search` 17、`import_preview` 12、`metadata_stage2` 8、`ops` 17、`runtime` 9、`samples` 5、`search` 13、`search_1_3c_regression` 7、`semantic_long` 2、`storage` 33）、`shiori-desktop` 8、`shiori-mcp` 38（`approval_tools` 1、`content_tools` 8、`end_to_end` 2、`export_tools` 1、`http_transport` 9、`metadata_tools` 5、`stdio` 4、`tools` 8）；doc-tests 0 项。另单独运行 `shiori-core` 的 `ops` 17、`approvals` 9、`export_delivery` 7、CLI `ops` 4 与 `cargo test -p shiori-desktop --locked` 8 项，均通过 |
| `pnpm --dir apps/desktop test` | 87 项通过，0 失败，0 跳过（Node 测试耗时约 377 ms；覆盖事件游标、元数据差异、白名单一致性、审批/交付、播放舞台、部分失败重试、Core 生命周期传输） |
| `pnpm --dir apps/desktop build` | 通过（`vue-tsc --noEmit` 与 Vite 构建成功） |
| `pnpm --dir apps/desktop tauri build --debug --no-bundle` | 通过，产出 `target/debug/shiori-desktop` |
| `cargo test -p shiori-desktop --locked` | 8 项通过，含 `core_binary_is_located_next_to_desktop_or_validated_override`、`start_validates_arguments_before_spawning_core`、`stop_requires_a_connected_runtime`、`restart_without_running_core_requires_library_dir` 与真实 Core 往返 `lifecycle_roundtrip_with_real_core_binary_when_available` |
| `PATH=/home/qingmu/code/Shiori/.scratch/final-verify/winwrap:$PATH LIBSQLITE3_SYS_USE_PKG_CONFIG=1 cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu --locked -- -D warnings` | 通过（exit 0）：完整 workspace（含 `apps/desktop/src-tauri`）Windows GNU 目标静态检查通过，前次因缺少 `x86_64-w64-mingw32-windres` 阻断的问题已修复并由 shim 验证；Windows 原生构建与运行未执行 |
| `node scripts/check-versions.mjs --json` | 通过：37 项检查，应用版本 0.1.0；Core API v0.23、MCP v0.17、设计书 v0.15、实现计划 v0.17、02-v1 v0.3、04-acceptance v0.12；schema 14；工具面 6/8/15；Tauri crate/api/cli 2.12（api 2.12.5、cli 2.12.6）与 `Cargo.lock`/`pnpm-lock.yaml` 对齐 |
| 端到端脚本（复制到 `.scratch/final-acceptance/e2e-run/`，仅调整临时路径，旧 `.scratch/final-verify/` 脚本与样本未改） | `regressions.py` → `ALL_REGRESSIONS_OK`：`reg1` 换版失效（FPS/替换内容）与人工值保留；`reg2` 标签晋升归属/回滚/显式重写保护；`reg3` 批量 `dry_run` 顺序一致；`reg4` 混合上传直接导入保留预检失败与同任务幂等重放；`reg5` 前端重试条件/播放舞台源码断言。`auto_approval.py` → `AUTO_APPROVAL_OK`：输出根自动审批、受限字段审批、无零授权误报、绑定重试一次性消耗。`delivery_e2e.py` → `ALL_OPS_E2E_OK`：输出根、受控导出（8 文件清单）、另存（8 帧新资产）、审批批量/管理员执行/测试时钟过期、重建索引、任务诊断、Core restart/upgrade、备份校验与恢复（旧会话拒绝、新会话重建检索/预览）均通过。`mcp_http_matrix.py` → `ALL_MCP_HTTP_OK`：三档 6/8/15、`tools/list_changed`、回环 HTTP 校验/SSE/batch/撤销/启动退出码 |

### 复核审计项修复与验证

提交 `3033a3e` 修复复核审计项并补充回归（库 schema 仍为 v14，无迁移；Core API v0.23 记录语义澄清）：

- 备份/恢复暂存保护与崩溃恢复：标记文件与进程锁清理、待记账发布恢复、预先存在目标不被占用、缺失核心表判无效、可移植路径与别名拒绝、快照 Blob 保护；`crates/shiori-core/tests/ops.rs` 的 `backup_create_verify_manifest_and_path_guards`、`backup_verify_detects_corruption`、`backup_verify_rejects_missing_required_catalog_tables`、`backup_protects_snapshot_blobs_from_purge_and_gc`、`backup_and_restore_paths_reject_portable_aliases`、`backup_cleanup_preserves_foreign_staging_and_concurrent_processes`、`fault_backup_after_rename_recovers_with_same_idempotency_key`、`fault_restore_after_rename_recovers_with_same_idempotency_key`、`pending_publication_does_not_claim_preexisting_destinations` 均通过（17 项全过）。
- 审批 `target_session_id` 规则与绑定请求多项限制：`approvals.rs::approval_request_target_session_id_rules`、`approval_id_metadata_requests_reject_multiple_items` 通过（`approval_id` 元数据请求多项返回 `invalid_request`，`field = "items"`、`reason = "single_item_required"`）；`auto_approval.py` 与 `delivery_e2e.py` 复验通过。
- `maintenance rebuild-index --wait` 只等待派生相关任务：`crates/shiori-cli/src/main.rs` 单元 `rebuild_wait_only_waits_for_derived_related_jobs` 与 `crates/shiori-cli/tests/ops.rs::cli_rebuild_wait_ignores_unrelated_jobs_and_times_out_on_derived_backlog` 通过；`delivery_e2e.py` 的 `ops-maintenance` 复验通过。
- 桌面受控启动/停止/重启独立 Core（`a27acb4`）：`apps/desktop/src-tauri/src/lib.rs` 8 项 Rust 测试（含真实 Core 往返）与前端 `lifecycle.test.ts`、`transport.test.ts`、`labels.test.ts`、`methods.test.ts`（含于 87 项）通过；窗口只经管理通道调用 `admin.shutdown` 并使用同目录 `shiori-core` 启动独立进程，不直接访问数据库/Blob/索引。

### 已实现能力与证据

| 能力 | 自动测试/实现证据 | 契约与文档 |
|---|---|---|
| 输出根与会话输出范围（0.2.0 已取消） | 原输出根/授权用例已移除，改为直接导出目标校验与交付测试（见 0.2.0 验收记录）；桌面方法白名单同步移除 `admin.output_root.*` | Core API v0.30 §8.38–§8.39、v0.30 变更记录 |
| 受控导出、原子发布与交付记录 | `crates/shiori-core/tests/export_delivery.rs`（7 项：`export_frames_source_files_manifest_limits_and_validation`、`export_crash_after_rename_recovers_delivery_and_detects_target_mismatch`、`export_crash_before_rename_rebuilds_and_rechecks_permissions_root_and_version`、`deliveries_visibility_pagination_and_gc_staging_cleanup` 等）；`crates/shiori-mcp/tests/export_tools.rs::export_assets_tool_validation_submit_get_job_and_errors`；`crates/shiori-cli/tests/delivery.rs::cli_export_save_as_and_job_commands`；`delivery_e2e.py` 导出/重复幂等冲突/清单校验 | Core API v0.23 §8.39、§9.4；MCP v0.17 §3.15；桌面 `AssetExportPanel.vue`、`DeliveriesPanel.vue` |
| 另存为新资产与派生关系 | `crates/shiori-core/tests/export_delivery.rs::save_as_scopes_metadata_derivation_blob_reuse_and_multifile`、`save_as_validation_errors_and_delivery_source`；`crates/shiori-cli/tests/delivery.rs::cli_export_save_as_and_job_commands`；`delivery_e2e.py` 另存序列与静态图 | Core API v0.23 §8.40；桌面 `AssetSaveAsPanel.vue`、`OrganizeView.vue` 的 derivation 展示 |
| 人工审批、策略与绑定重试 | `crates/shiori-core/tests/approvals.rs`（9 项：`approval_request_target_session_id_rules`、`approval_request_reuse_policy_limits_and_state_machine`、`approval_id_metadata_requests_reject_multiple_items`、`capability_rejection_creates_reusable_tier_approval_and_retry_works`、`approval_execute_rejects_bound_actions_and_atomic_restricted_failure_creates_approval`、`output_root_approvals_and_export_grant_flow`、`bulk_trash_threshold_dry_run_review_and_bound_retry`、`approvals_lazy_expire_with_clock_restart`、`retention_purge_and_restricted_metadata_approvals`）；`crates/shiori-mcp/tests/approval_tools.rs::update_metadata_and_delete_assets_approval_ids_are_forwarded`；`crates/shiori-cli/tests/approval.rs::cli_approval_policy_request_decide_execute_and_revoke`；本地 `auto_approval.py` 与 `delivery_e2e.py` 批量/管理员执行/过期；桌面 `apps/desktop/src/core/approval.test.ts` | Core API v0.23 §8.41（含 §8.11/§8.13/§8.25 绑定重试）；MCP v0.17 §3.7、§3.13；桌面 `ApprovalsView.vue`、`SettingsApprovalPolicy.vue` |
| 备份创建/只读校验/恢复与迁移 | `crates/shiori-core/tests/ops.rs`（17 项，含 `backup_create_verify_manifest_and_path_guards`、`backup_verify_detects_corruption`、`backup_verify_rejects_missing_required_catalog_tables`、`backup_protects_snapshot_blobs_from_purge_and_gc`、`backup_restore_roundtrip_clears_runtime_and_rebuilds`、`backup_restore_rejects_inconsistent_catalogs_and_allows_purged_blobs`、`backup_restore_migrates_v13_backup_and_cleans_failed_migration`、`schema_v13_to_v14_migration_failure_rolls_back_and_retry_succeeds`、`fault_backup_and_restore_staging_cleanup_and_retry`、`fault_backup_after_rename_recovers_with_same_idempotency_key`、`fault_restore_after_rename_recovers_with_same_idempotency_key`、`pending_publication_does_not_claim_preexisting_destinations`、`backup_cleanup_preserves_foreign_staging_and_concurrent_processes`、`backup_and_restore_paths_reject_portable_aliases`）；`crates/shiori-cli/tests/ops.rs::cli_backup_create_verify_restore_ops`；`delivery_e2e.py` 备份/恢复/恢复库启动 | Core API v0.23 §1、§8.42；`packaging/release/INSTALL.md` §6 |
| 索引重建、任务诊断与 Core 重启/升级 | `crates/shiori-core/tests/ops.rs::maintenance_rebuild_index_search_and_all_scope`、`jobs_diagnose_findings_limits_and_read_only`、`migration_committed_catalog_with_stale_library_meta_restarts`；`crates/shiori-cli/tests/ops.rs::cli_maintenance_rebuild_index_and_job_diagnose_ops`、`cli_core_restart_upgrade_and_failure_exit_codes`、`cli_rebuild_wait_ignores_unrelated_jobs_and_times_out_on_derived_backlog`；`delivery_e2e.py` 的 `ops-maintenance`、`ops-restart-upgrade` | Core API v0.23 §8.3、§8.43、§8.44；实现计划 v0.17 §1.3；桌面 `StatusView.vue` |
| 桌面管理通道、受控 Core 生命周期与 3.2 界面 | `apps/desktop/src/core/methods.ts` 与 `apps/desktop/src-tauri/src/lib.rs` 白名单一致；`methods.test.ts`、`approval.test.ts`、`delivery.test.ts`、`lifecycle.test.ts`、`transport.test.ts` 等 87 项前端测试通过；`src-tauri/src/lib.rs` 8 项 Rust 测试通过（含 `core_start`/`core_stop`/`core_restart` 与真实 Core 往返）；`pnpm --dir apps/desktop tauri build --debug --no-bundle` 通过；`ConnectionGate.vue`/`StatusView.vue` 提供启动/停止/重启独立 Core 入口 | MCP v0.17 §7（`assets.save_as`、`deliveries.*`、审批、备份、索引重建属于 Core API/CLI/桌面入口，不加入工具面）；实现计划 v0.17 §1、§1.3；`packaging/release/INSTALL.md` §4 |
| 契约与文档同步 | Core API v0.23、MCP v0.17、设计书 v0.15、实现计划 v0.17、本记录 v0.12 | 审计语义澄清与 `target_session_id`/`approval_id` 多项限制见 Core API v0.23 变更记录；`RELEASE.json` 由 `check-versions` 同步记录各版本 |

### 实测范围与待验证项

- 本次本地实测覆盖 Linux 自动测试、桌面前端与 Rust 单元测试、Tauri debug 构建、四个端到端脚本、审计修复回归与 Linux 发布归档冒烟；未在原生 Tauri 窗口内执行点击、WebView 交互或平台文件对话框测试。
- **未验证平台/环境**：GitHub Actions 实际运行与 artifact 上传（仅静态核对 `.github/workflows/ci.yml` 与脚本一致）；Windows 原生构建与运行（仅完成 Windows GNU 目标 clippy 静态检查，本地 Windows zip 仅验证打包器/清单，不是原生工件）；Arch 容器 `makepkg` + `pacman -U` 安装及 `/usr/bin` 冒烟；发布版桌面二进制（`tauri build --no-bundle` 未在本机执行，本地归档使用 debug 桌面二进制）。
- **模型与质量**：自动化测试与验收使用本地确定性 HTTP 测试 provider；真实外部模型的描述/标签/向量/OCR 质量、延迟、计费与出域授权未在本轮测量，不得标记为已验证。

## 阶段 3.3 实测验收记录

2026-12-20 在 `feat/v1-standalone` 分支（HEAD `a27acb4`，工作区仅验收文档更新）完成本地发布脚本与 Linux 工件验收。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.99.1`、`cargo 1.99.1`、Node.js v24.22.3、pnpm 12.29.0。契约：[MCP v0.17](../contracts/mcp.md)、[Core API v0.23](../contracts/core-api.md)；脚本与文档：[`scripts/check-versions.mjs`](../../scripts/check-versions.mjs)、[`scripts/package-release.mjs`](../../scripts/package-release.mjs)、[`scripts/release-smoke.mjs`](../../scripts/release-smoke.mjs)、[`packaging/release/INSTALL.md`](../../packaging/release/INSTALL.md)；自动测试：[`crates/shiori-mcp/tests/http_transport.rs`](../../crates/shiori-mcp/tests/http_transport.rs)。

| 命令或任务 | 实测结果 |
|---|---|
| `node --check scripts/*.mjs` | 通过（4 个脚本语法检查） |
| `node scripts/check-versions.mjs --json` | 通过：37 项检查，应用 0.1.0、契约/手册版本（Core API v0.23、MCP v0.17、实现计划 v0.17、04-acceptance v0.12）、schema 14、工具面 6/8/15、Tauri 2.12 与锁文件、成员版本 |
| `cargo build --release --locked -p shiori-core -p shiori-cli -p shiori-mcp` | 通过（1m33s）；与 `target/debug/shiori-desktop`（debug 桌面二进制，明确标注）组合打包本地 Linux 归档 |
| `node scripts/package-release.mjs --target linux-x64 --bin-dir .scratch/final-acceptance/bin-linux-final --out-dir .scratch/final-acceptance/dist-final --json` | 通过：`shiori-0.1.0-linux-x64.tar.gz`（55411434 bytes，SHA-256 `210f157c351100007355593c8c92f4f5822e21b9dcfddb78001399ede380e34b`），entries 12，sidecar 自校验通过 |
| `node scripts/package-release.mjs --target windows-x64 --bin-dir .scratch/final-acceptance/bin-win-final --out-dir .scratch/final-acceptance/dist-final --json` | 通过：`shiori-0.1.0-windows-x64.zip`（55389687 bytes，SHA-256 `95fe65942da4a65b6466ec82bfa47fe14a00c1c7c51a7dca4be0a406f740b960`），entries 7；**仅验证打包器与清单**（把 Linux 二进制改名为 `.exe`，不是 Windows 原生工件，也未运行 `release-smoke --platform windows`） |
| `node scripts/package-release.mjs --verify <归档> --extract-dir <空目录> --json` | Linux/Windows 归档均返回 `ok: true`、`sidecar_verified: true`、`checksum_files` 11/6；解压到空目录成功（Linux 12 条目，Windows 7 条目） |
| `node scripts/package-release.mjs --verify <含唯一归档的目录> --json` | 通过；包含两个归档的目录按预期 exit 1（提示显式传入其中一个）；篡改归档按预期 exit 1；非空 extract-dir 按预期 exit 1 |
| `node scripts/release-smoke.mjs --bin-dir .scratch/final-acceptance/extract-linux-final --platform linux --output .scratch/final-acceptance/smoke-linux-final.json` | `ok: true`，HTTP 未跳过：导入 1 成功 0 失败；首搜（`smokeprobe`）rank 1、attempts 1、modes `[lexical]`、item_count 1；`asset get` 通过；stdio MCP 6 工具且搜索命中；HTTP MCP 6 工具、错误 Host 403 `host_not_allowed`；SHA256SUMS 11 个文件通过；`RELEASE.json` 清单校验通过；耗时约 689 ms |
| `.github/workflows/ci.yml` 静态核对 | 四个任务与脚本/文档一致：`build`（ubuntu/windows、pnpm 12.28.0、Node 24、check-versions、desktop test/build、fmt/clippy/workspace test、tauri debug）、`release`（release 三二进制 + `tauri build --no-bundle` + package-release + verify dist + upload `shiori-*`）、`release-smoke`（下载 artifact、`--verify downloaded --extract-dir extracted`、release-smoke）、`arch-package`（`archlinux:base-devel` 中 check-versions/package-arch/pacman -U/文件清单/`release-smoke --bin-dir /usr/bin`）；本地未实跑 CI，无 GitHub 运行链接 |

### 已实现能力与证据

| 能力 | 自动测试/实现证据 | 契约与文档 |
|---|---|---|
| MCP 回环 HTTP 传输与校验 | `crates/shiori-mcp/src/http.rs`、`crates/shiori-mcp/src/main.rs`；`crates/shiori-mcp/tests/http_transport.rs`（9 项：`http_startup_config_ready_file_shutdown_and_ipv6`、`http_request_validation_host_origin_auth_media_and_limits`、`http_jsonrpc_batch_errors_and_core_rate_limit_stay_200`、`http_sse_notifications_batch_order_and_accept_negotiation`、`http_and_stdio_20_tool_matrix_permissions_idempotency_revocation`（阶段 4.3 前为 19 工具矩阵名）、`http_search_pagination_missing_fields_errors_and_stale_version`、`http_resources_content_preview_errors_and_revocation`、`http_resources_content_too_large_and_ranged_content_read`、`http_shared_server_state_restart_and_concurrent_requests`）；本地 `mcp_http_matrix.py` → `ALL_MCP_HTTP_OK` | MCP v0.17 §1.2–1.4、§8；实现计划 v0.17 §1 |
| 15 工具双传输与权限/审批矩阵 | `http_transport.rs` 9 项；`crates/shiori-mcp/tests/export_tools.rs`、`approval_tools.rs`、`stdio.rs`、`tools.rs`、`content_tools.rs`（8 项）、`metadata_tools.rs`（5 项）；`crates/shiori-mcp/src/schema.rs`（6/8/15）；本地 `mcp_http_matrix.py`（三档 6/8/15、通知、HTTP batch/SSE/撤销、stdio 撤销） | MCP v0.17 §2.2–2.3、§3.1–3.15、§7–8；`scripts/check-versions.mjs` 工具面校验 |
| 版本对齐、发布打包与干净安装冒烟 | `scripts/check-versions.mjs`（37 项通过）；`scripts/package-release.mjs`（Linux tar.gz/Windows zip 打包、`--verify`、`--extract-dir`、失败场景按预期拒绝）；`scripts/release-smoke.mjs`（Linux 解压目录首搜、`asset get`、stdio 6 工具、HTTP Host 403/initialize/tools/list/search_assets 通过）；`scripts/package-arch.mjs`；`.github/workflows/ci.yml`（静态一致，未执行） | 实现计划 v0.17 §1、§1.3；`packaging/release/INSTALL.md` |
| 桌面构建与白名单 | `apps/desktop/src/core/methods.test.ts`（白名单与 Rust 桥接一致）、`approval.test.ts`、`delivery.test.ts`、`lifecycle.test.ts`、`transport.test.ts` 等 87 项前端测试；`apps/desktop/src-tauri/src/lib.rs` 8 项 Rust 测试；`pnpm --dir apps/desktop build` 与 `tauri build --debug --no-bundle` 通过 | 实现计划 v0.17 §1.3 |

### 实测范围与待验证项

- **未执行项**：GitHub Actions 的 Linux/Windows 原生构建、`release`/`release-smoke` 工件打包与上传、CI 日志与运行链接未生成（本轮只在本地验证脚本并静态核对 workflow）；Windows 原生构建/运行与 `release-smoke --platform windows` 未执行；Arch 容器（`archlinux:base-devel`）的 `makepkg`/`pacman -U`/`/usr/bin` 冒烟未执行；发布版 `shiori-desktop`（`tauri build --no-bundle`）未构建，本地 Linux 归档使用 `target/debug/shiori-desktop`。
- **本地已验证**：Linux 上的 37 项版本检查、4 个脚本语法、Linux 归档与校验清单、Windows zip 打包器/清单、解压目录完整 HTTP 首搜冒烟、失败场景拒绝，以及阶段 3.2 列出的 307 项 workspace + 87 项前端 + 8 项桌面 Rust 与 4 个端到端脚本。
- **不得外推**：本地 Linux 平台与实际执行的脚本结果不代表 Windows 原生、Arch 实机、CI runner、原生 GUI 点击或真实外部模型的验证结论。

## 0.1.1 会话自助与桌面布局复验（2026-12-21）

2026-12-21 在本地 Linux 完成 0.1.1 迭代验证（应用版本 0.1.1，Core API v0.27、MCP v0.20、设计书 v0.16、实现与交付计划 v0.18，库 schema 仍为 v14 无迁移）：

| 能力 | 自动测试/实现证据 | 契约与文档 |
|---|---|---|
| 自助只读会话与无限制有效期 | `crates/shiori-core/tests/runtime.rs::session_open_self_service_and_unlimited_expiry`（任意主体/适配器 `session.open`、拒绝 token/管理通道/幂等键/提权字段、提权后 token 不变、`ttl_seconds=0` 与 `never_expires`/哨兵时间、刷新不可缩短、审计）；`crates/shiori-cli/tests/lifecycle.rs` 覆盖 `session refresh --ttl-seconds 0` 与 `Expires: unlimited` 文本；`crates/shiori-api/tests/contract_examples.rs` 保持既有 SessionInfo JSON 兼容 | Core API v0.27 §3、§8.4；设计书 v0.16 §6.3 |
| MCP 无令牌自动会话与 HTTP 自动令牌 | `crates/shiori-mcp/tests/stdio.rs::auto_session_opens_read_only_reuses_cache_elevates_and_reopens_after_revoke`（自动只读、缓存复用、人工提权 8 工具、撤销后自动重开）；`crates/shiori-mcp/tests/http_transport.rs::http_auto_session_ready_file_token_reuse_and_revoke_reopen`（ready-file `token`、复用同一会话、提权/撤销重开）；`scripts/release-smoke.mjs` 无手动 `session issue`，stdio/HTTP 均通过自动会话冒烟（本地 `.scratch/smoke-011/smoke.json`） | MCP v0.20 §1、§8；`packaging/release/INSTALL.md` §5 |
| 桌面端会话与布局 | `apps/desktop/src/views/SessionsView.vue` 自动会话说明/永不过期展示/无限制选项/折叠手动签发；`AdminSettingsView.vue` 与管理页/整理页 tab 按钮样式；`AppNav.vue` 移除重复描述；`tauri.conf.json` 默认宽度 900；全局 `.form-control` 兼容、卡片/网格 `min-width: 0` 与表格横向滚动包装；`pnpm --dir apps/desktop test`（87 项）与 `pnpm --dir apps/desktop build` 通过；本地浏览器在 500/600/700/900/1280/1600 宽度逐页检查无页面横向溢出，管理设置各标签页与展开会话均正常 | 版本检查 `node scripts/check-versions.mjs --json`（37 项，应用版本 0.1.1） |

## 0.2.0 桌面体验迭代验收记录（2026-12-22）

2026-12-22 在本地 Linux 完成 0.2.0 桌面体验迭代验证（应用版本 0.2.0，Core API v0.30、MCP v0.22、设计书 v0.19、实现与交付计划 v0.21，库 schema 仍为 v14 无迁移；MCP 15 工具与档位 7/9/15，`export_assets` 为只读工具）：

### 范围

- 首次使用与本地偏好：`WelcomeView` 创建/打开/最近素材库、路径与目录标记预检、自动启动/连接独立 Core、切换素材库停止当前 Core；本地偏好（最近素材库、上次库/运行时目录、智能体档案、提示）存于桌面端库外。
- 五视图信息架构：素材库（素材/回收站/集合）、导入、智能体（智能体/活动与审计）、待处理（审批/任务）、设置（AI 与分析、导出与交付、数据与备份、规则、系统与诊断）；默认窗口 1120×720（最小 860×600）。
- 导入向导：拖拽或选择文件/文件夹，经 Rust 桥接准备 admin 所有上传会话（`admin.upload_session.create` 省略 `session_id`）并分块上传，自动帧结构检测、草稿预览（棋盘格/浅色/深色）、可修正帧结构/序列、元数据确认、提交与任务跟踪。
- 连接 AI 向导：DSH/通用 MCP 客户端预设，支持本地 stdio 与桌面托管的回环 HTTP。stdio 生成含 `shiori-mcp` 路径、素材库目录（`SHIORI_LIBRARY_DIR`；默认运行时不再暴露运行时目录，桌面连接自定义运行时 Core 时按需附加 `SHIORI_RUNTIME_DIR`）与主体 ID 的配置（不含令牌）；HTTP 由桌面启动 `shiori-mcp http` 回环服务并展示 URL 与只读会话 Bearer 令牌，生成带 `Authorization` 头的客户端配置，可由桌面停止；重启桌面后服务停止，重新启动可能更换端口/令牌。复制/另存 JSON，或对文件选择器选中的配置文件先展示合并预览（HTTP 预览隐藏令牌），确认后备份并合并标准 `mcpServers` 配置（桥接仅接受选择器选中的路径）。
- MCP 库目录优先启动：`shiori-mcp`（stdio 与 `http`）支持 `SHIORI_LIBRARY_DIR`/`--library`，只读取素材库 `library.json`（含有效 UUID 的 `library_id`）核对库身份并自动解析内部运行时目录；Core 未运行时用同目录 `shiori-core`/`SHIORI_CORE_BIN` 启动独立进程并等待就绪，已运行同库 Core 则复用（自定义运行时需相同 `SHIORI_RUNTIME_DIR`/`--runtime-dir`，否则返回可操作错误）；运行中的 Core 服务其他库或运行期间切换库时拒绝操作，自动只读会话模式返回 `conflict`/`library_mismatch`（覆盖 `tools/list` 与 `resources/read`），固定 token 跨库返回 `unauthenticated`/`invalid_token`；自动会话缓存仅在库身份核对通过后写入，校验失败不写缓存；已启动的独立 Core 不因适配器认证/校验失败被停止；配置错误与 Core 失败保持稳定退出码且不输出路径/token；桌面 stdio 配置在自定义运行时 Core 下按需附带 `SHIORI_RUNTIME_DIR`。
- 智能体与待办：按主体归并会话为智能体卡片、本地档案、档位/有效期/删除与撤销（卡片上直接提供明显入口）；待处理审批卡片区分“批准并执行”/“批准，等待 AI 重试”，失败/部分任务与待审批计入侧边栏提醒徽标；回收站浏览与恢复；设置重分组与诊断。
- 只读直接导出：`assets.export`/`export_assets` 归为只读能力，调用方直接指定库与运行时目录之外的绝对 `target_dir` 和可选新 `relative_dir`；移除输出根登记/授权/会话输出范围与输出根审批动作，桌面移除输出根管理与智能体导出目录配置，仅保留交付记录与直接目标导出面板。Core 拒绝符号链接、文件系统根、路径穿越、与库/运行时目录重叠和覆盖既有目标，并保留原子发布、版本化清单、交付记录与审计。
- Core 补充：`admin.upload_session.create` 的 `session_id` 可选（admin 所有上传会话；data 会话仍只能使用绑定自身会话，admin 可使用任意）；`admin.trash.list` 管理员只读回收站分页列表（按 `purge_after`/`asset_id` 排序）；data 通道成功鉴权后节流更新 `last_used_at`（约每 60 秒一次，不写审计/事件）。

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.30、MCP v0.22、设计书 v0.19、实现计划 v0.21；库 schema v14；MCP 工具 15 个（7/9/15） |
| 前端测试 | `pnpm --dir apps/desktop test` | 132 项通过，0 失败 |
| 前端构建 | `pnpm --dir apps/desktop build` | 通过（`vue-tsc --noEmit` 与 Vite 构建；仅有 >500 kB chunk 提示） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| workspace 测试 | `cargo test --workspace --locked` | 通过：364 项通过，0 失败（含桌面 Rust 46 项） |
| 只读直接导出 | `cargo test -p shiori-core --test export_delivery --test approvals --locked`；`cargo test -p shiori-cli --test delivery --test approval --locked`；`cargo test -p shiori-mcp --test export_tools --test tools --test http_transport --locked` | 通过：只读会话直接导出、目标路径安全校验（相对/符号链接/库或运行时重叠/已存在/重复目标）、无输出根授权与审批、移除 API/动作拒绝、三档工具可见 7/9/15、MCP 导出工具契约与 HTTP 矩阵 |
| MCP 库目录自动启动与身份校验 | `cargo test -p shiori-mcp --test library_autostart --locked`（7 项）、`cargo test -p shiori-mcp --test http_transport http_library_directory_autostarts_core_and_serves_library --locked`（1 项） | 库目录测试 7 项（stdio：`--library` 优先/EOF 仍启动独立 Core、跨进程复用、拒绝服务其他库的 Core 且不写缓存、运行中切库后 `tools/list` 与 `resources/read` 返回 `conflict`/`library_mismatch` 且不写缓存、固定 token 跨库返回 `unauthenticated`/`invalid_token`、自定义运行时覆盖与未覆盖错误提示、标记/参数/空运行时退出码 2；HTTP：无效标记退出码 2 与另一库 Core 退出码 1 均不写 ready-file/不泄露路径）与 HTTP 正常启动测试（仅库目录配置写入 ready-file、initialize/tools/list、双适配器复用同一 Core、退出后 Core 仍运行且 ready-file 清理、stdout/stderr 无路径或 token 泄漏）全部通过；均使用真实临时库与真实 `shiori-core`/`shiori-mcp` 二进制 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked` | 46 项通过，0 失败（含真实 Core 生命周期往返、上传准备/取消、偏好存储与 MCP 配置备份/合并） |
| Tauri 原生构建 | `pnpm --dir apps/desktop tauri build --debug --no-bundle` | 通过（生成 `target/debug/shiori-desktop`，包含 0.2.0 桥接与 `rfd` 原生对话框依赖） |
| Cargo 元数据锁定校验 | `cargo metadata --format-version 1 --locked --no-deps > /dev/null` | 通过（退出码 0） |

### 手工/浏览器与未验证项

- 2026-12-22 在隔离临时库（4 个合成 PNG 样本）上启动独立 Core，使用 Vite 开发联调桥走查：欢迎页（停止 Core 并清空本地偏好）、素材库自动列表/搜索/详情、回收站、导入页（浏览器模式提示）、智能体页与“连接 AI”向导（DSH / 通用 MCP 客户端）、待处理审批卡片并实际点击“批准并执行”完成一次提档审批、设置五个分区；在 900×600、1280×720、1600×900 视口逐页检查无页面横向溢出。走查中修复并复验：切换视图时重置滚动位置（原实现会保留上一视图的滚动位置）、900 宽度下回收站“恢复”按钮被横向滚动遮挡、当前权限按钮处于禁用态导致选中不明显、连接向导弹窗标题与关闭按钮换行。
- 桌面端原生文件对话框、拖拽上传、本地偏好持久化、Tauri 窗口点击，以及“连接 AI”HTTP 方式的启动/停止/令牌复制界面未在上述自动测试或浏览器联调桥中手工覆盖；其底层路径/上传/配置合并逻辑由桌面 Rust 46 项测试覆盖，托管 HTTP 服务的启动、initialize 请求与停止由真实 Core/`shiori-mcp` 二进制集成测试覆盖，但仍需在真实图形桌面会话中手工复验（Linux/Windows 均依赖平台 WebView 与图形会话）。
- 未验证：原生对话框/拖拽/Tauri 窗口点击的实际 GUI 交互、Windows 原生运行、Arch 实机安装、GitHub Actions 0.2.0 实跑、真实第三方 MCP 网关进程接入（自动启动/复用 Core 已由真实 `shiori-mcp` 子进程与临时库覆盖）与真实外部模型供应商。

## 阶段 4.1 实测验收记录（2026-12-23）

2026-12-23 在本地 Linux 完成阶段 4.1 连续选材与任务控制验证（应用版本仍为 0.2.0；Core API v0.31、MCP v0.23、设计书 v0.20、实现与交付计划 v0.22；库 schema 从 v14 单次迁移至 v15，新增 `candidate_sets`/`candidate_items`/`job_history` 与 `jobs` 取消请求列；MCP 19 工具与档位 11/13/19）：

### 范围

- **Core**：`session.capabilities` 按档位过滤允许方法并返回任务范围、候选集限额与支持类型；候选集创建/读取/更新/删除/列表/预览/写回、所有者隔离与惰性过期、捕获版本/修订/序列/帧及解析状态（`valid`/`version_changed`/`trashed`/`missing`/`frame_missing`/`sequence_missing`）；`assets.find_similar` 复用当前视觉索引、硬过滤、同源/近似副本合并、资产/帧粒度、编号预览与绑定游标、无提供方/无索引稳定错误；`jobs.cancel` 排队取消/执行中协作停止（导出、导入、另存、分析）/已取消幂等/终态不破坏输出，只追加任务历史与可见性/所有权校验。
- **MCP**：工具面 15→19，新增只读 `find_similar`、`manage_candidates`（六动作严格按动作校验并返回对应 DTO/预览图块）、`cancel_job`、`get_capabilities`（Core `SessionCapabilities` + `visible_tools`，不泄露令牌）；`get_assets`/`get_previews`/`update_metadata` 增加可选候选引用模式并保持旧请求兼容；`tools/list` 档位裁剪为 11/13/19，`tools/list_changed` 继续生效；stdio 与回环 HTTP 工具矩阵与行为一致；工具描述/instructions/HTTP 与 SSE 测试同步。
- **CLI**：新增 `shiori capabilities`、`shiori candidate create/get/update/delete/list/preview/write-metadata`、`shiori find-similar` 与 `shiori job cancel`（支持 `--json` 与稳定 snake_case 输出，不打印令牌/库内路径）；候选预览可 `--output` 写 PNG；错误保持稳定退出码与错误码/原因文本。
- **桌面端最小同步**：`apps/desktop/src/core/methods.ts` 与 `apps/desktop/src-tauri/src/lib.rs` 的 `ALLOWED_METHODS` 同步加入 `session.capabilities`、`candidates.*`、`assets.find_similar`、`jobs.cancel`；`api.ts` 增加薄包装；`methods.test.ts` 增加白名单断言；未新增或改动 UI 视图。
- **契约与文档**：MCP 契约 v0.23（§2.1 指令、§2.2 工具可见数、§2.3 映射、§3.2/§3.3/§3.7 候选参数、§3.16–§3.19 新工具、§4–§9）；`scripts/check-versions.mjs` 与发布/冒烟脚本工具面计数更新为 19/11/13/19；`packaging/release/INSTALL.md`、`AGENTS.md`、`docs/IMPLEMENTATION.md` 与本节同步。验收中修复 Core 工作树中的编译/取消收尾缺陷（`jobs.rs` 尝试次数与 `JobKind::Unknown` 分支、`similar.rs` 参考校验消息类型、`worker.rs` 对 import/save_as 取消结果摘要收尾、Core `phase4_1.rs` 会话签发调用）后再跑全量验证。

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.31、MCP v0.23、设计书 v0.20、实现计划 v0.22、库 schema v15；MCP 工具 19 个（11/13/19） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：387 项，0 失败（`shiori-api` 29；`shiori-cli` 20（单元 1；`analysis` 2、`approval` 1、`content` 4、`delivery` 1、`import_preview` 1、`lifecycle` 1、`metadata_admin` 1、`ops` 4、`phase4_1` 3、`search` 1）；`shiori-core` 240（单元 16；`analysis` 37、`approvals` 9、`content_stage3` 19、`export_delivery` 11、`frame_modes` 9、`hybrid_search` 17、`import_preview` 12、`metadata_stage2` 8、`ops` 17、`phase4_1` 15、`runtime` 10、`samples` 5、`search` 13、`search_1_3c_regression` 7、`semantic_long` 2、`storage` 33）；`shiori-desktop` 46；`shiori-mcp` 52（单元 1；`approval_tools` 1、`content_tools` 8、`end_to_end` 2、`export_tools` 1、`http_transport` 11、`library_autostart` 7、`metadata_tools` 5、`phase4_1` 3、`stdio` 5、`tools` 8））；doc-tests 0 |
| 阶段 4.1 Core 测试 | `cargo test -p shiori-core --test phase4_1 --locked` | 15 项通过：v14→v15 新库/迁移、能力查询按档位/管理通道、候选集管理限额/隔离/过期、候选解析/预览/写回/审批/换版/回收站、相似检索成功/无索引/无提供方、参考形状错误统一、候选写回幂等/前置顺序/批次配额、任务取消（排队/终态/可见性/执行中导出、分析协作停止、导入部分输出、save_as/import/analysis 清理）、重启重试与任务历史 |
| 阶段 4.1 CLI 测试 | `cargo test -p shiori-cli --test phase4_1 --locked` | 3 项通过：`capabilities` 与候选 create/get/update/preview/write-metadata/delete、`find-similar` 参考校验/无提供方/成功相似检索/预览与候选引用、`job cancel` 终态/排队/已取消幂等/历史/未知任务错误；既有 CLI 测试 schema 断言更新为 v15 |
| 阶段 4.1 MCP 测试 | `cargo test -p shiori-mcp --test phase4_1 --locked`；`cargo test -p shiori-mcp --locked` | 新增 3 项通过：工具面 11/13/19 与 schema、`get_capabilities` 无令牌、候选集全生命周期与跨会话隔离、候选引用在 `get_assets`/`get_previews`/`update_metadata` 的读写回、`find_similar` 校验/视觉提供方/成功排序/同源选项/游标/内联预览/候选参考、`cancel_job` 排队/终态/已取消/所有权；MCP 合计 52 项全通过（含 19 工具 stdio/HTTP 矩阵与 `tools/list_changed`） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 133 项通过（新增阶段 4.1 白名单测试 1 项），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过（仅 >500 kB chunk 提示） |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked` | 46 项通过（白名单由前端 `methods.test.ts` 与 Rust 列表一致性用例覆盖；本次未改桌面 Rust 桥接实现/UI） |

### 实测范围与待验证项

- 新增阶段 4.1 测试均使用真实临时库与真实 `shiori-core`/`shiori-cli`/`shiori-mcp` 进程；MCP/CLI 的相似检索成功路径使用本地常量视觉向量桩（不调用外部模型），排序/游标/预览与预览块在同一真实 Core 上验证。
- 既有平台与外部验证项不变：Windows 原生运行与构建、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制、原生桌面 GUI 交互与真实外部模型供应商仍未验证，不得以本地 Linux 自动测试结果替代；桌面端阶段 4.1 仅同步桥接白名单与薄 API 包装，未新增 UI 页面，因此未执行新的桌面手工走查。

## 阶段 4.2 实测验收记录（2026-12-23）

2026-12-23 在本地 Linux 完成阶段 4.2 模型切换与索引代次验证（应用版本仍为 0.2.0；Core API v0.32、MCP v0.23、设计书 v0.21、实现与交付计划 v0.23；库 schema 从 v15 单次迁移至 v16，新增部署局部性/固定目标/外部用量列、`analysis_index_heads` 与重建分析唯一索引；MCP 工具面保持 19 个工具与档位 11/13/19）：

### 范围

- **Core / API / 契约（上一轮实现，本轮复核）**：外部/本地/混合部署与任务局部性；本地任务免外调授权但保留启用/策略/窗口/完整派生暂停/预算/并发/提供方就绪约束，用量与出域日志记录 `external` 标志；`space_id` 确定性派生与索引头/代次/回滚；`admin.analysis.capabilities`、`admin.analysis.switch.preview/submit/activate/rollback`、`admin.analysis.index.status` 与 `admin.analysis.index.compare`；固定目标单元调度隔离、`provider_changed`、取消/恢复/重试；提供方身份变更同步活跃索引头；检索按活跃索引头空间加载并报告可选代次/空间字段；冻结样本比较指标、差值、计费与审计且不切换索引头。详见 Core API v0.32 §7.6、§8.14、§8.20–§8.23、§8.51–§8.55 与设计书 v0.21 §10。
- **CLI**：
  - 扩展现有 `shiori analysis provider set`：新增 `--deployment external|local|hybrid`（默认 `external`）、可重复/逗号分隔 `--local-capability <TaskKind>` 与 `--shared-image-text-space`；`provider set`/`list` 文本输出追加部署、本地能力与共享空间字段，既有参数与行为兼容；校验错误沿用 Core 的 `invalid_request`/`invalid_value` 与非零退出。
  - 新增 `shiori analysis capabilities [--json]`：展示提供方部署、本地/外部任务划分、空间与维度、活跃任务解析（提供方状态、局部性、外调要求、活跃索引头代次/空间）、活跃索引头与覆盖摘要；`--json` 输出 `AnalysisCapabilitiesResult`。
  - 新增 `shiori analysis switch preview|submit|activate|rollback`：
    - `preview`/`submit` 以 `--targets <JSON_OR_FILE>` 接受目标数组或 `{targets:[...]}`，范围选项沿用批次命令（`--asset-id`、`--asset-class`、`--collection-id`/`--collection`、`--retry-failed`），`submit` 支持 `--idempotency-key`；JSON 输出完整结果，文本输出目标和汇总（job id、单元数、复用数、预计调用/费用、外部/本地调用、等待原因与排除项）。
    - `activate`/`rollback` 支持 `--task-kind`、`--provider-id`（仅激活）、`--expected-generation`、`--allow-partial`（仅激活）与 `--idempotency-key`；文本输出头部视图或策略回退结果。
  - 新增 `shiori analysis index status [--task-kind KIND] [--json]`：输出四类任务的活跃/上一代索引头、构建任务进度、两代覆盖、提供方空间（共享空间任务并集、维度一致性、当前/上一代标记、覆盖与全预算日用量费用、外部/本地调用与费用）以及当日外部/本地用量汇总。
  - 新增 `shiori analysis index compare --task-kind KIND (--provider-ids ID,ID | --from SELECTOR --to SELECTOR) --samples <JSON_OR_FILE> [--limit N] [--json]`：`SELECTOR` 支持 `provider:<id>`、`generation:<N>`、`head:active|previous` 或 JSON/文件形式的 `AnalysisCompareSelector`；样本文件为数组或 `{samples:[...]}`；文本输出两空间、样本哈希、两侧指标、差值与说明；错误保持非零退出与稳定原因。
- **MCP**：本轮不改工具面与 schema（仍 19 个工具、档位 11/13/19）；`docs/contracts/mcp.md` v0.23 仅维持对 Core API v0.32 与设计书 v0.21/实现计划 v0.23 的引用一致，`check-versions` 通过。
- **桌面端**：本轮未同步 `admin.analysis.*` 新方法到桌面桥接白名单或界面（按任务以 CLI/Core 验收为准，不做大 UI）；未来模型切换界面接入时再扩展 `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs` 与 `api.ts`。
- **文档与验收**：新增 `crates/shiori-cli/tests/phase4_2.rs`；更新本记录、`docs/IMPLEMENTATION.md`（v0.23 同版本补充）、`AGENTS.md` 与 `README.md` 的阶段 4.2 状态；`scripts/check-versions.mjs`、`packaging/release/INSTALL.md` 的工具面/版本语义不变。

### 关键测试证据

- **Core `phase4_2`（18 项，`crates/shiori-core/tests/phase4_2.rs`）**：
  1. `provider_deployment_validation_and_locality_usage`：混合缺本地能力/本地能力非子集/本地与外部声明本地能力/共享空间缺双向量能力的校验；本地任务 `outbound_authorized=false` 可执行且零外部调用。
  2. `local_selection_and_mixed_search_survive_external_outage`：本地与混合任务局部性、检索在外部提供方不可用时降级。
  3. `switch_preview_submit_activate_rollback_and_spaces`：切换预演/提交/幂等复用与同键异参冲突、固定单元落库、部分覆盖阻止激活与 `allow_partial`、首次激活回退策略、再次激活形成两代头部、两代覆盖/空间用量与权威指纹不变、回滚交换代次。
  4. `scheduled_window_mid_switch_partial_coverage_costs_and_resume`：定时窗口中途切换、部分覆盖、费用与续跑。
  5. `frozen_sample_compare_metrics_billing_audit_and_head_unchanged`：冻结样本指标/差值/查询向量计费与审计、活跃索引头不变。
  6. `switch_interrupted_recovery_retry_failed_and_old_head`：切换批次中断恢复、`retry_failed` 与旧索引头查询。
  7. `switch_provider_failure_timeout_and_identity_change`：提供方失败/超时/身份变化与 `provider_changed` 隔离。
  8. `switch_cancel_queued_and_running_pinned_work`：排队取消跳过固定单元、执行中取消协作停止并保留在途结果、取消后恢复重建与旧头不变。
  9. `provider_identity_update_synchronizes_active_head_and_degrades_explicitly`：提供方身份更新同步活跃索引头并显式降级。
  10. `local_provider_recheck_recomputes_locality_and_outbound_logging`：准备延迟期间本地提供方改为外部且未授权，复核拒绝外发、等待原因与用量 `external` 一致，授权后外部调用标志正确。
  11. `search_notes_report_each_modality_head_degradation`：禁用/删除单一模态索引头提供方时按模态输出 `provider_disabled`/`provider_missing` 说明，词法结果保持可用。
  12. `index_status_expands_shared_image_text_space_tasks_and_usage`：共享图文空间仅存文本向量时仍列出双任务、维度、覆盖、活跃标记与外部用量并集。
  13. `retry_failed_creates_new_unit_when_cancelled_target_changed`：取消后提供方身份或输入摘要变化再 `retry_failed` 新建当前目标单元并保留旧跳过行。
  14. `queued_retarget_matches_provider_identity_when_providers_coexist`：多提供方排队共存时普通批次按身份原地更新，不误改或冲突其他身份队列。
  15. `pinned_missing_provider_reports_provider_missing_wait_reason`：固定单元目标提供方缺失时优先报告 `provider_missing` 而非错误的外发授权等待。
  16. `search_retries_when_head_changes_during_query_call`：检索查询向量调用期间索引头身份/代次变化触发快照复核重试。
  17. `compare_retries_when_head_identity_changes_during_query_call`：冻结样本比较期间索引头身份变化触发快照复核重试并显式说明 `provider_changed`。
  18. `schema_v15_rows_migrate_to_v16_with_external_and_pinned_defaults`：v15→v16 迁移保留既有 provider/unit/usage/outbound 行并填充 `external=1` 与 `provider_pinned=0` 默认值。
- **CLI `phase4_2`（4 项，`crates/shiori-cli/tests/phase4_2.rs`）**：均使用真实临时 Core、真实 `shiori`/`shiori-core` 二进制与本地 HTTP 提供方桩（不调用真实模型）。
  1. `cli_provider_deployment_validation_and_capabilities`：`provider set` 的混合/本地/共享空间校验错误（非零退出与稳定原因），外部/本地/混合/共享/禁用提供方的 `analysis capabilities` JSON 与文本输出（部署、局部/外部任务、共享空间、默认策略解析的局部性与状态），本地目标预演 `local_calls=1/external_calls=0`（`outbound_authorized=false`），禁用提供方预演 `restricted_units=1/wait_reason=provider_disabled/零预计调用`。
  2. `cli_switch_preview_submit_activate_rollback_and_index_status`：基线批次、能力查询、切换预演（JSON 文件与未知资产排除）、提交与幂等重放/同键异参冲突、固定目标批次成功、首次激活与回退策略、两代头部（stub-b → stub-a）的 `index status` 两代覆盖/空间费用/外部调用、文本输出、回滚交换代次与过时代次冲突。
  3. `cli_switch_cancel_skips_queued_units_and_keeps_head_unset`：阻塞提供方桩使切换批次处于执行中，`job cancel` 返回 `cancel_requested`，释放后在途单元结算、排队单元跳过未派发（仅 1 次调用），任务终态 `cancelled`、索引头未建立、空间覆盖 1 且用量/费用仅 1，重复取消幂等 `already_cancelled`。
  4. `cli_index_compare_frozen_samples_and_errors`：冻结样本比较（`--provider-ids empty,good` 与 `--from provider:empty --to provider:good` 文本输出）、空空间与已构建空间指标/差值/硬约束违规/费用（`provider_calls=3`、`cost_cents=9`）、查询向量桩调用与用量记账、活跃索引头与策略不变；选择器数量/互斥、无活跃头 `conflict/no_index_head`、非法任务 `invalid_request/invalid_value`、非法样本等错误非零退出。

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.32、MCP v0.23、设计书 v0.21、实现计划 v0.23、本记录 v0.18；库 schema v16；MCP 工具 19 个（11/13/19） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：410 项，0 失败（`shiori-api` 29；`shiori-cli` 24（单元 1；`analysis` 2、`approval` 1、`content` 4、`delivery` 1、`import_preview` 1、`lifecycle` 1、`metadata_admin` 1、`ops` 4、`phase4_1` 3、`phase4_2` 4、`search` 1）；`shiori-core` 259（单元 16；`analysis` 37、`approvals` 9、`content_stage3` 19、`export_delivery` 11、`frame_modes` 9、`hybrid_search` 17、`import_preview` 12、`metadata_stage2` 8、`ops` 18、`phase4_1` 15、`phase4_2` 18、`runtime` 10、`samples` 5、`search` 13、`search_1_3c_regression` 7、`semantic_long` 2、`storage` 33）；`shiori-desktop` 46；`shiori-mcp` 52（单元 1；`approval_tools` 1、`content_tools` 8、`end_to_end` 2、`export_tools` 1、`http_transport` 11、`library_autostart` 7、`metadata_tools` 5、`phase4_1` 3、`stdio` 5、`tools` 8））；doc-tests 0 |
| 阶段 4.2 Core 测试 | `cargo test -p shiori-core --test phase4_2 --locked` | 18 项通过（见上；使用真实临时库与本地提供方桩） |
| 阶段 4.2 备份 v16 校验 | `cargo test -p shiori-core --test ops --locked backup_verify_and_restore_reject_missing_v16_schema_objects` | 通过（缺失 `analysis_index_heads` 或任一 v16 新列时 verify 报 `catalog_integrity_failed`，restore 以 `backup_invalid` 拒绝且不创建目标） |
| 阶段 4.2 CLI 测试 | `cargo test -p shiori-cli --test phase4_2 --locked` | 4 项通过（见上；覆盖 provider set/capabilities、切换预演/提交/激活/回滚/两代覆盖/费用、取消批次、冻结样本比较与错误路径） |
| 既有 CLI 回归 | `cargo test -p shiori-cli --locked` | 24 项通过，0 失败（既有 `analysis` 等断言在 DTO 扩展后保持通过） |

### 实测命令与待验证项

- 本地复现命令：`cargo test -p shiori-core --test phase4_2 --locked`、`cargo test -p shiori-cli --test phase4_2 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`。CLI 典型流程：`shiori analysis provider set ... --deployment local --json` → `shiori analysis capabilities --json` → `shiori analysis switch preview/submit --targets <file>` → `shiori analysis switch activate --task-kind text_embedding --provider-id <id> --expected-generation N --json` → `shiori analysis index status --task-kind text_embedding --json` → `shiori analysis index compare --task-kind text_embedding --provider-ids a,b --samples <file> --json` → `shiori analysis switch rollback ...`.
- 已验证：本地/外部/混合部署校验与局部性、策略与显式索引头解析、切换预演/固定目标批次/激活/回滚（含首次回退策略与两代交换）、两代覆盖/费用/外部与本地调用、取消（排队与执行中在途结果保留）、冻结样本比较及计费/不切头、CLI 幂等与稳定错误退出；测试均使用本地 HTTP 桩，不触达真实外部模型。
- 未验证：真实外部模型供应商/本地模型运行时，Windows 原生运行与构建、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制与真实桌面 GUI 交互仍沿用既有未验证项；本轮未改桌面端桥接与 UI，也未新增桌面手工走查或模型切换界面验收。

## 阶段 4.3 实测验收记录（2026-12-23）

2026-12-23 在本地 Linux 完成阶段 4.3 权利事实与独立读取访问控制适配与验收（应用版本仍为 0.2.0；Core API v0.33、MCP v0.25、设计书 v0.22、实现与交付计划 v0.24；库 schema v17；MCP 20 工具与档位 12/14/20）：

### 范围

- **权利事实与独立访问控制（Core/API 已实现，由本轮适配验收）**：每资产 7 个权利字段（`source_credential`、`license_scope`、`valid_from`、`valid_until`、`responsible_party`、`review_status`、`note`）以显式 `known` 标记区分已知/未知，修订/历史/来源与派生 `status`；`assets.rights.get` 数据只读、`admin.rights.get/revise/backfill/revert` 管理写入仅 admin；独立访问规则 `admin.access.rule.get/list/set/delete` 按主体绑定资源（`all`/`asset_ids`/`placement_prefix`）、固定字段域与集合范围，无规则保持全库读取、有规则默认拒绝、`allow` 并集、`deny` 优先，全路径过滤检索/详情/预览/内容/集合/覆盖率/事件/任务/交付/导出与写边界。
- **MCP（工具面 19→20）**：新增只读 `get_rights`（映射 `assets.rights.get`，`ReadOnly` 档位；返回 Core `RightsView` 结构化结果与紧凑文本摘要——已知/未知字段、状态、复核值、字段来源与可选历史；支持 `fields`/`include_history`；隐藏资产 `not_found`，显式请求不可读字段 `out_of_scope`/`field_out_of_scope`，未知字段/非法参数由 schema 拒绝且不泄露不可读字段）；`search_assets` 过滤与 `list_facets` 显式字段支持 `rights_status`/`rights_review_status`/`rights_license_scope`/`rights_responsible_party`/`rights_missing_fields`（facet 默认 12 项不变）；工具数变为 20，档位裁剪为 12/14/20，stdio 与回环 HTTP 工具列表一致，`initialize` instructions 与 `get_capabilities.visible_tools` 同步；字段过滤与访问拒绝均由 Core 执行，适配器不复制领域规则。
- **CLI**：新增 `shiori rights get`（`--asset-id`、`--fields`、`--include-history`）、`rights revise`（`--expected-revision`、`--updates`、`--reason`、幂等键）、`rights backfill`（`--items`、`--dry-run`、`--atomic`、`--batch-id`、幂等键）、`rights revert`（`--to-revision`、`--fields`、`--reason`、幂等键），以及 `shiori access-rule list/get/set/delete`（`--rule`、`--expected-revision`、`--rule-id`、`--principal-kind`/`--principal-id`、`--limit`、幂等键）；`search --filters` 可透传权利过滤；统一 `--json`、稳定 snake_case 输出与错误退出。
- **桌面端最小同步**：`apps/desktop/src/core/methods.ts`、`apps/desktop/src-tauri/src/lib.rs` 的 `ALLOWED_METHODS`、`apps/desktop/src/core/api.ts` 薄包装与 `methods.test.ts` 加入 `assets.rights.get`、`admin.rights.get/revise/backfill/revert` 与 `admin.access.rule.get/list/set/delete`；本轮未新增权利/访问控制 UI 页面或手工走查。
- **契约与文档**：`docs/contracts/mcp.md` v0.25（§1/§2.2/§2.3、§3.1/§3.5/§3.16/§3.20、§4/§5/§6/§7/§8/§9），`docs/IMPLEMENTATION.md` v0.24 同版本补充，`AGENTS.md`、`README.md`、`packaging/release/INSTALL.md` 与 `scripts/check-versions.mjs`/`package-release.mjs`/`release-smoke.mjs` 工具面计数为 20/12/14/20。

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 4.3 Core（既有） | `crates/shiori-core/tests/phase4_3.rs`（19 项；交付时 10 项，复验补充 9 项） | v16→v17 迁移与种子、权利修订/校验/状态/幂等/审计/元数据隔离、补录/回退/搜索过滤/facet、访问规则 CRUD/代次/游标/主体隔离、字段/集合过滤与写边界、预览/事件/任务/交付/导出发布复核、候选/相似/覆盖率、备份 v17 与负向校验、机器建议/OCR 隐藏、跨主体相似过滤、0.3.0 复验补充隐藏+已清除候选不泄露版本/修订及标签/集合成员变化不改变访问范围 |
| 阶段 4.3 CLI | `crates/shiori-cli/tests/phase4_3.rs`（2 项） | `rights get` 种子/字段过滤/历史/人类输出；`revise` 幂等、键复用冲突、非法时间 `invalid_time_format`、值不允许、未知字段、`stale_revision`、非法 `--fields` 退出码 2；`backfill` 预演不写、仅补未知并跳过已知、批次来源、原子回滚；`revert` 恢复显式未知与字段范围、`stale_revision`；`search --filters` 权利过滤；`access-rule set/list/get/delete` 幂等、作用域与字段校验、`missing_field`/`stale_revision`/`not_found`、`--limit`、JSON 文件输入 |
| 阶段 4.3 MCP | `crates/shiori-mcp/tests/phase4_3.rs`（3 项） | 工具数 12/14/20 与 20 工具 schema（`get_rights` 字段枚举、搜索权利过滤、facet 权利字段）；`get_rights` 全量/字段过滤/历史/来源、非法字段与未知参数 schema 拒绝、受限主体仅见可读字段（`status = unknown` 且文本不泄露隐藏字段）、显式不可读字段 `out_of_scope`、隐藏资产 `not_found`；搜索 5 类权利过滤与 facet 统计；受限主体搜索/facet 越权字段错误与可见过滤；stdio 与 HTTP `tools/list` 名称与数量一致 |
| 20 工具双传输矩阵 | `crates/shiori-mcp/tests/http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation`（阶段 4.3 时名为 20 工具矩阵，阶段 5.1 更名并扩展） | 阶段 4.3 时三档 `tools/list` 12/14/20、20 个工具 stdio/HTTP 响应一致（含 `get_rights`）；阶段 5.1 起 13/15/21 与 21 个工具一致、隐藏工具、未知工具、撤销与 SSE 通知 |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.33、MCP v0.25、设计书 v0.22、实现计划 v0.24、本记录 v0.19；库 schema v17；MCP 工具 20 个（12/14/20） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：425 项，0 失败（`shiori-api` 29；`shiori-cli` 26（单元 1；`analysis` 2、`approval` 1、`content` 4、`delivery` 1、`import_preview` 1、`lifecycle` 1、`metadata_admin` 1、`ops` 4、`phase4_1` 3、`phase4_2` 4、`phase4_3` 2、`search` 1）；`shiori-core` 269（单元 16；`analysis` 37、`approvals` 9、`content_stage3` 19、`export_delivery` 11、`frame_modes` 9、`hybrid_search` 17、`import_preview` 12、`metadata_stage2` 8、`ops` 18、`phase4_1` 15、`phase4_2` 18、`phase4_3` 10、`runtime` 10、`samples` 5、`search` 13、`search_1_3c_regression` 7、`semantic_long` 2、`storage` 33）；`shiori-desktop` 46；`shiori-mcp` 55（单元 1；`approval_tools` 1、`content_tools` 8、`end_to_end` 2、`export_tools` 1、`http_transport` 11、`library_autostart` 7、`metadata_tools` 5、`phase4_1` 3、`phase4_3` 3、`stdio` 5、`tools` 8））；doc-tests 0 |
| 阶段 4.3 CLI 测试 | `cargo test -p shiori-cli --test phase4_3 --locked` | 2 项通过（见上） |
| 阶段 4.3 MCP 测试 | `cargo test -p shiori-mcp --test phase4_3 --locked` | 3 项通过（见上） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 134 项通过（新增阶段 4.3 白名单测试 1 项），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过（仅 >500 kB chunk 提示） |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 46 项通过；白名单与 `methods.test.ts` 保持一致 |

### 实测命令与待验证项

- 本地复现命令：`cargo test -p shiori-cli --test phase4_3 --locked`、`cargo test -p shiori-mcp --test phase4_3 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`。CLI 典型流程：`shiori rights get --asset-id <ID> --json` → `shiori rights revise --asset-id <ID> --expected-revision 1 --updates <file> --idempotency-key k --json` → `shiori rights backfill --items <file> --dry-run --json` → `shiori access-rule set --rule <file> --json` → `shiori access-rule list --json`.
- 本轮 MCP/CLI 测试均使用真实临时库与真实 `shiori-core`/`shiori-cli`/`shiori-mcp` 进程（MCP 另起真实回环 HTTP 适配器进程）；固定测试时钟 `2026-12-23T12:00:00Z` 验证期限派生状态与过期边界；未调用外部模型。
- 未验证项沿用：Windows 原生运行与构建、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制、原生 GUI 交互与真实外部模型供应商仍未验证，不得以本地 Linux 自动测试替代；桌面端阶段 4.3 仅同步桥接白名单、薄 API 包装与白名单测试，未新增权利/访问控制 UI 页面，因此未执行新的桌面手工走查。

## 阶段 5.1 实测验收记录（2026-12-23）

2026-12-23 在本地 Linux 完成阶段 5.1 格式适配与内容定位适配与验收（应用版本仍为 0.2.0；Core API v0.34、MCP v0.27、设计书 v0.23、实现与交付计划 v0.25；库 schema v18；MCP 21 工具与档位 13/15/21）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0；本机外部工具 `pdftotext 26.12.0`（Poppler）与 `unzip 6.00`（Info-ZIP）。

### 范围

- **Core/API/存储（随本轮工作树实现，由本轮适配与验收覆盖）**：库 schema v18——`asset_classes` 注册表（`static_image`/`frame_sequence`/`document`/`timed_media`/`model`/`bundle`/`opaque`，支持状态由运行时给出）、`version_file_refs.relative_path` 与新文件角色（`manifest`/`subtitle`/`model`/`material`/`animation`/`motion`/`expression`）、`content_profiles`/`content_units` 派生表、`search_documents.content_json`、`assets.asset_class` 外键；`FrameStructureMode::None` 非帧资产空 FrameMap；非 PNG 并行内容管线（Aseprite/TexturePacker/LibGDX/Spine 图集、Godot `.tres`、Unity `.meta`、文本/JSON/Markdown/CSV/TSV/SRT/WebVTT/ASS/HTML/SVG/PDF/ZIP 与 opaque）；`content.formats/inspect/units/read_unit/preview`（阶段 5.1 的 5 个只读 Core 方法，隐藏资产 `not_found`、字段级 deny 不隐藏内容、懒重建 profile/units）；搜索 `content_locations` 与 `format_id`/`format_subtype` 过滤、facet 格式字段；源包导出 `shiori-export-package` v1 与清单可选 `source_format`/`relative_path`；非帧 `assets.save_as`/frames 导出拒绝；v18 备份校验/恢复清空内容派生并懒重建、索引重建修复内容派生；`assets.frame_structure.detect` 对图集/引擎返回候选、对非帧返回能力信息。
- **MCP（工具面 20→21）**：新增只读 `inspect_content`（`ReadOnly` 档位；`action` 枚举 `formats`/`inspect`/`units`/`read_unit`/`preview` 按动作严格校验并分别映射 `content.formats/inspect/units/read_unit/preview`；`structuredContent` 为对应 Core DTO 原样对象；文本摘要展示格式能力/支持版本/外部工具可用性与版本、解析与预览状态、parser 版本、warnings/dependencies、单元定位符与截断、受控预览 blocks/sheets/cues/entries；HTML/SVG 不输出脚本、事件属性或外部引用；隐藏资产/版本/单元/缺少依赖统一 `not_found`）；`search_assets` 过滤 schema/透传支持 `format_id`/`format_subtype`（`asset_class` 扩展全部注册类别、`frame_structure_mode` 增加 `none`），卡片 `content_locations` 原样透传并在文本卡块逐条提示 `unit_id`/定位符/片段；`list_facets` `fields` 显式支持 `format_id`/`format_subtype`；`read_content` 支持非图片文档字节范围与新增文件角色；非帧资产 `get_previews` 由 Core 返回稳定 `unsupported_type`（`details.reason = "unsupported_asset_class"`、`details.preview_method = "content.preview"`）并由适配器原样透传、不伪造预览，引导改用 `inspect_content` 的 `preview`。工具数 21（只读 13、`metadata_write` 15、`full_content_write` 21），stdio 与回环 HTTP `tools/list` 一致，`initialize` instructions 与 `get_capabilities.visible_tools` 同步。
- **CLI**：新增 `shiori content formats`、`content inspect --asset-id ID [--version-id VID] [--include-units] [--units-limit N] [--units-cursor C]`、`content units --asset-id ID [--version-id VID] [--kind KIND] [--limit N] [--cursor C]`、`content read-unit --asset-id ID --unit-id U [--version-id VID] [--offset N] [--max-chars N]`、`content preview --asset-id ID [--version-id VID] [--unit-id U] [--page N] [--time-ms MS] [--max-chars N] [--limit N]`；统一 `--json`（输出 Core DTO 原样字段）与稳定文本输出（不输出脚本/主动内容或库内路径），参数错误退出码 2、Core 错误非零退出；导入 manifest/plan/commit 支持非 PNG 文本/表格/字幕/HTML/SVG 文件包（`frame_structure` 省略或 `none`），`search` 文本输出 `content_locations` 定位行。
- **桌面端最小同步**：`apps/desktop/src/core/methods.ts`、`apps/desktop/src-tauri/src/lib.rs` 的 `ALLOWED_METHODS`、`apps/desktop/src/core/api.ts` 薄包装与 `apps/desktop/src/core/methods.test.ts` 加入 `content.formats/inspect/units/read_unit/preview`；未新增内容格式/单元 UI 页面或手工走查。
- **契约与文档**：`docs/contracts/mcp.md` v0.27（§2.1/§2.2/§2.3、§3.1/§3.3–§3.5/§3.16/§3.19/§3.21、§4–§9），`docs/IMPLEMENTATION.md` v0.25 同版本补充，`AGENTS.md`、`README.md`、`packaging/release/INSTALL.md`、`docs/handbook/03-full.md` 与 `scripts/check-versions.mjs`/`package-release.mjs`/`release-smoke.mjs` 工具面计数更新为 21/13/15/21。

### 格式能力矩阵（`content.formats` 实测输出）

本机 `content.formats` 返回 19 个格式条目与 7 个类别行；`asset_classes` 中 `static_image`/`frame_sequence`/`document`/`bundle`/`opaque` 为 `supported = true`，`timed_media`/`model` 为保留行（`supported = false`）。`parse_state` 取值 `parsed`/`partial`/`unsupported`/`tool_missing`/`failed`，`preview_state` 取值 `ready`/`partial`/`unsupported`/`tool_missing`/`failed`；外部工具在调用时探测并返回实际版本。

| format_id | 类别 | 支持版本 | 解析器 | 外部工具（本机实测） | 能力 |
|---|---|---|---|---|---|
| `png` | `static_image` | `1.0` | `shiori-png-frames@1` | — | parse/preview/frames/export_source |
| `aseprite_json` | `frame_sequence` | `1.x` | `shiori-aseprite-json@1` | — | parse/preview/frames/export_source |
| `texture_packer_json` | `frame_sequence` | `1.x` | `shiori-texture-packer-json@1` | — | parse/preview/frames/export_source |
| `libgdx_atlas` | `frame_sequence` | `classic`, `9-patch` | `shiori-libgdx-atlas@1` | — | parse/preview/frames/export_source |
| `spine_atlas` | `frame_sequence` | `3.8`, `4.x` | `shiori-spine-atlas@1` | — | parse/preview/frames/export_source |
| `godot_tres` | `frame_sequence` | `3`, `4` | `shiori-godot-tres@1` | — | parse/preview/frames/export_source |
| `unity_meta` | `frame_sequence` | `2019.4+` | `shiori-unity-meta@1` | — | parse/preview/frames/export_source |
| `plain_text` | `document` | `utf-8`, `utf-16le`, `utf-16be` | `shiori-plain-text@1` | — | parse/preview/locations/export_source |
| `json_document` | `document` | `utf-8`, `utf-16` | `shiori-json-document@1` | — | parse/preview/locations/export_source |
| `markdown` | `document` | `commonmark-subset` | `shiori-markdown@1` | — | parse/preview/locations/export_source |
| `csv` | `document` | `rfc4180` | `shiori-csv@1` | — | parse/preview/locations/export_source |
| `tsv` | `document` | `1` | `shiori-tsv@1` | — | parse/preview/locations/export_source |
| `srt` | `document` | `srt` | `shiori-srt@1` | — | parse/preview/locations/export_source |
| `webvtt` | `document` | `vtt` | `shiori-webvtt@1` | — | parse/preview/locations/export_source |
| `ass` | `document` | `v4+`, `v4.00+` | `shiori-ass@1` | — | parse/preview/locations/export_source |
| `html` | `document` | `html5-subset` | `shiori-html@1` | — | parse/preview/locations/export_source |
| `svg` | `document` | `1.1`, `2.0` | `shiori-svg@1` | — | parse/preview/locations/export_source |
| `pdf` | `document` | `1.4`, `1.5`, `1.6`, `1.7`, `2.0` | `shiori-pdf@1` | `pdftotext`（可用，`26.12.0`；必需，缺失为 `tool_missing`） | parse/preview/locations/export_source |
| `zip` | `bundle` | `zip`, `zip64` | `shiori-zip@1` | `unzip`（可用，`6.00`；文本条目提取必需，缺失时条目列表仍可用） | parse/preview/locations/export_source |
| `opaque` | `opaque` | — | `shiori-opaque@1` | — | export_source（`parse_state = unsupported`） |

### 各格式族样本与降级证据

| 格式族 | 正常样本 | 缺件 / 换版 / 损坏 / 降级 | 证据与结果 |
|---|---|---|---|
| 图集：Aseprite、TexturePacker、LibGDX、Spine | 合成 32×16 纹理 + 2 帧描述（旋转/裁边/pivot/时长/命名 Tags/多页）；`atlas_formats_parse_geometry_sequences_and_missing_dependencies` 导入 4 种描述成功，跨格式源矩形/`rotated`/`trim`/`pivot` 与播放顺序一致；Spine 多页重复区域名生成 `reg`/`reg#2` 且记录 `texture` 角色文件相对路径 | Spine 包缺页依赖（多页只给一页）→ 逐项 `invalid_request` + `details.reason = "missing_dependency"`，同批其余 5 项仍成功（`partial`）；Aseprite 缺纹理同样 `missing_dependency`；源包 `assets.export`（`source_files`）导出后用 `shiori-export-package` v1 清单回读并重新解析成功 | Core `crates/shiori-core/tests/phase5_1.rs::atlas_formats_parse_geometry_sequences_and_missing_dependencies`；MCP `phase5_1` 导入 Aseprite+纹理并 `inspect_content inspect` 返回 `format_id = aseprite_json`、`preview_via = previews.get`、单元数 0、`preview` 返回 `kind = unsupported` |
| 引擎：Godot `.tres`、Unity `.meta` | Godot 3/4 `AtlasTexture`/`SpriteFrames` 与 Unity 2019.4+ `TextureImporter` 精灵表描述（含依赖纹理与 ext_resource）解析为 FrameMap/Sequence，保留源描述文件 | 缺依赖纹理 → 逐项 `missing_dependency` 且不影响同批；换版：`assets.replace_content` 替换描述包后重新解析 profile/units 并生成新版本 FrameMap（旧版本保留）；`assets.frame_structure.detect` 对图集描述返回候选、对文档返回 `unsupported_type` + 能力 | Core `phase5_1.rs::godot_and_unity_descriptions_parse_dependencies_and_reparse_on_replace`、`detect_and_previews_capability_for_non_frame_and_atlas` |
| 文本/表格/字幕：plain_text（含 UTF-16LE BOM）、Markdown、CSV、TSV、SRT、WebVTT、ASS | 合成文本、标题/段落、RFC 4180 CSV（含 CRLF）、UTF-16LE 中文、SRT 两段 cue、WebVTT、ASS（含 `{\b1}` 覆盖标签）；`inspect`/`units` 返回确定性 `unit_id` 与定位符（heading/paragraph 行列/时间码/单元格），`read_unit` 按 `offset`/`max_chars` 截断并报告 `total_chars`；CSV 两处 `alpha` 在搜索中返回 `content_locations` 两个单元格（B2/A4），SRT 返回 1000/5000 两段 cue；`content.preview` 返回 `table`/`subtitles` 受控摘要 | 文档族无外部依赖，缺件不适用；换版由阶段 5.1 版本不可变与 `replace_content` 非 PNG 重解析语义覆盖（Core `documents...` 与 `backup/restore` 懒重建）；不支持的旧格式/损坏由 PDF 版本与 ZIP 损坏样本、未知格式 `opaque` 及超限预算覆盖；CLI `phase5_1` 通过 CLI manifest 导入 Markdown/CSV/SRT/HTML/SVG/文本并验证 `inspect`/`units`/`read-unit`/`preview`/搜索定位/错误退出（隐藏版本 `not_found`、越界 `offset` `out_of_range`、游标不匹配 `invalid_cursor`）；MCP `phase5_1` 验证同样动作与 schema 校验 | Core `phase5_1.rs::documents_tables_subtitles_locations_search_and_acl`；CLI `crates/shiori-cli/tests/phase5_1.rs`（2 项）；MCP `crates/shiori-mcp/tests/phase5_1.rs`（3 项） |
| HTML/SVG | 含 `<script>`、`onclick`、外部链接与事件属性的合成 HTML 与 SVG；解析只保留静态文本/元素定位符（`h1`/`p`/`a` 文本、SVG `title`/`text`/`desc`），`content.preview` 的 `blocks`/文本摘要与 `units` 均不含 `evil`/`alert`/`onclick`/`https://`/`<script` | 主动内容隔离由 Core 清洗；CLI/MCP `phase5_1` 分别断言文本摘要/预览/结构化块不泄露脚本、事件或外部引用；`content.preview` 标记 `truncated` 且受 `max_chars` 约束 | Core `phase5_1.rs::documents...`；MCP/CLI `phase5_1` 的 `page.html`、`vector.svg` 断言 |
| PDF、ZIP、opaque 与工具缺失 | 合成 PDF 1.4 两页（`AlphaKeyword`/`SharedTerm`）与 ZIP（`folder/note.txt` + 二进制条目）；本机 `pdftotext`/`unzip` 可用时 PDF 解析 2 页段落、搜索返回两页定位，ZIP 列出条目并索引文本条目，`content.preview` 返回 `document_text`/`archive_entries`；未知格式 `unknown.bin` 保存为 `opaque`，`parse_state = unsupported`、`capability.supported = false`，源字节仍可读取与导出 | 损坏/拒绝样本：加密 PDF → `encrypted_pdf`；PDF 1.2 → `unsupported_type`/`unsupported_format_version`；ZIP 路径穿越 → `zip_path_traversal`、符号链接 → `zip_unsafe_entry`、加密 → `encrypted_zip`、嵌套归档 → `nested_archive`、损坏字节 → `invalid_zip`、超高压缩比 → `content_limit_exceeded`；单包失败不影响同批成功项（`partial`）。工具缺失：CLI `phase5_1` 以空 `PATH` 启动 Core（`pdftotext`/`unzip` 探测为 `available=false`），PDF/ZIP 仍导入成功并可读源字节，`content.inspect` 返回 `parse_state = tool_missing`、`preview_state = tool_missing`、`warnings` 含 `tool_missing`；PDF `preview` 为空 `blocks`，ZIP `preview` 仍列出条目但文本条目无 `text`；MCP `phase5_1` 按 `which(pdftotext)`/`which(unzip)` 分支断言 `parsed` 或 `tool_missing` | Core `phase5_1.rs::pdf_zip_opaque_formats_limits_and_tool_missing`（本机工具存在走正常分支；核心分支另由工具缺失逻辑与 CLI 空 PATH 实测覆盖）；CLI `phase5_1::cli_content_tool_missing_degrades_pdf_import_and_inspect`；MCP `phase5_1::inspect_content_actions_formats_units_preview_and_errors` |
| 非帧预览与备份/恢复边界 | 非帧文档 `previews.get` 返回 `unsupported_type`（`reason = unsupported_asset_class`、`preview_method = content.preview` 并附能力），`content.preview` 返回 `document_text`；帧包/PNG 帧继续走 `previews.get`，`content.preview` 返回 `unsupported` 且 `capability.preview_via = previews.get` | v18 备份负向校验（缺表/列/外键孤儿拒绝）、恢复到新库路径后内容派生清空，首次 `content.inspect` 按权威文件包懒重建（CSV 等）；索引重建修复缺失 profile/units 并重建检索文档 | Core `phase5_1.rs::detect_and_previews_capability_for_non_frame_and_atlas`、`schema_v18_migration_backup_restore_and_content_rebuild`；MCP `phase5_1` 非帧 `get_previews` 稳定错误断言与 `inspect_content preview unsupported` 断言 |

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 5.1 Core | `crates/shiori-core/tests/phase5_1.rs`（12 项；0.3.0 复验新增 ragged CSV 预览内存界限） | v18 迁移/备份负向校验/恢复重建；图集 4 格式几何/序列/缺件/跨格式对比/旋转角度与 LibGDX index 序列/源包导出复验；Godot/Unity 解析/缺件/换版重解析与替换单源快照；文本/表格/字幕/HTML/SVG 定位、搜索多处定位、Unicode/大小写搜索、ACL 隐藏与错误形状；预览标题字段访问、表格预算、字幕过滤与 Unicode 搜索；PDF/ZIP/opaque 限制、损坏/加密/穿越/嵌套/不安全条目/临时 ZIP 清理与工具缺失分支；非帧检测与预览能力错误；内容预算逐级拒绝 |
| 阶段 5.1 CLI | `crates/shiori-cli/tests/phase5_1.rs`（2 项） | 真实临时 Core/CLI：非 PNG manifest 导入 6 个文档；`content formats` 能力/工具输出；`inspect`（含/不含 units、错误）；`units` 分页/类型过滤/游标绑定；`read-unit` 字符范围/截断/越界/隐藏版本；`preview` 表格/字幕时间过滤/单单元/HTML/SVG 清洗；`search --filters` 格式过滤与 `content_locations`；`content.read` 非图片字节范围；空 `PATH` 下 PDF/ZIP `tool_missing` 降级且源文件可读 |
| 阶段 5.1 MCP | `crates/shiori-mcp/tests/phase5_1.rs`（3 项） | 21 工具与 13/15/21 档位、`get_capabilities.visible_tools`、`inspect_content`/搜索格式过滤/facet schema；`inspect_content` 全部五动作正常结果与文本摘要、参数/动作/范围/游标/offset 错误；非帧 `get_previews` 保持 `unsupported_type` 不伪造预览；PDF/ZIP 按工具存在性断言；隐藏资产/受限访问下 `inspect`/`units`/`read_unit`/`preview` 统一 `not_found` 且不泄露，限制主体搜索只返回允许资产；`read_content` 非图片文档范围/全文 |
| 21 工具双传输矩阵 | `crates/shiori-mcp/tests/http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation` | 三档 `tools/list` 13/15/21；21 个工具 stdio 与 HTTP 响应一致（含 `inspect_content`）、隐藏工具 `capability_required`、未知工具、撤销与 SSE 通知 |
| 桌面白名单/薄包装 | `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs`、`api.ts`、`methods.test.ts` | `content.formats/inspect/units/read_unit/preview` 进入前后端一致白名单并有 `methods.test.ts` 用例；提供薄 API 包装（返回 `Params`），未新增 UI |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.34、MCP v0.27、设计书 v0.23、实现计划 v0.25、本记录 v0.20；库 schema v18；MCP 工具 21 个（13/15/21） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：453 项，0 失败（`shiori-api` 30；`shiori-cli` 28（单元 1；`analysis` 2、`approval` 1、`content` 4、`delivery` 1、`import_preview` 1、`lifecycle` 1、`metadata_admin` 1、`ops` 4、`phase4_1` 3、`phase4_2` 4、`phase4_3` 2、`phase5_1` 2、`search` 1）；`shiori-core` 291（单元 19；`analysis` 37、`approvals` 9、`content_stage3` 19、`export_delivery` 11、`frame_modes` 9、`hybrid_search` 17、`import_preview` 12、`metadata_stage2` 8、`ops` 18、`phase4_1` 15、`phase4_2` 18、`phase4_3` 18、`phase5_1` 11、`runtime` 10、`samples` 5、`search` 13、`search_1_3c_regression` 7、`semantic_long` 2、`storage` 33）；`shiori-desktop` 46；`shiori-mcp` 58（单元 1；`approval_tools` 1、`content_tools` 8、`end_to_end` 2、`export_tools` 1、`http_transport` 11、`library_autostart` 7、`metadata_tools` 5、`phase4_1` 3、`phase4_3` 3、`phase5_1` 3、`stdio` 5、`tools` 8））；doc-tests 0 |
| 阶段 5.1 CLI 测试 | `cargo test -p shiori-cli --test phase5_1 --locked` | 2 项通过（见上） |
| 阶段 5.1 MCP 测试 | `cargo test -p shiori-mcp --test phase5_1 --locked` | 3 项通过（见上） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 135 项通过（新增阶段 5.1 白名单测试 1 项），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过（仅 >500 kB chunk 提示） |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 46 项通过；白名单与 `methods.test.ts` 保持一致 |

### 实测命令与待验证项

- 本地复现命令：`cargo test -p shiori-core --test phase5_1 --locked`、`cargo test -p shiori-cli --test phase5_1 --locked`、`cargo test -p shiori-mcp --test phase5_1 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`。CLI 典型流程：写入非 PNG manifest → `shiori import plan/commit` → `shiori content formats` → `shiori content inspect --asset-id ID --include-units --json` → `shiori content units --asset-id ID --kind paragraph --limit 1 --json` → `shiori content read-unit --asset-id ID --unit-id U --offset 0 --max-chars 64 --json` → `shiori content preview --asset-id ID --time-ms 1500 --json` → `shiori search alpha --filters '{"format_id":"csv"}' --json`。
- 本轮 Core/CLI/MCP 测试均使用真实临时库与真实 `shiori-core`/`shiori-cli`/`shiori-mcp` 进程（MCP 另起真实回环 HTTP 适配器进程）；工具版本来自本机 `pdftotext 26.12.0` 与 `unzip 6.00`，PDF/ZIP 工具缺失场景通过 CLI 测试以空 `PATH` 启动 Core 实测（同时验证 `available=false`、`tool_missing` 状态与源文件可读/条目列表保留）；未调用外部模型。
- 未验证项沿用：Windows 原生运行与构建、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制、原生 GUI 交互与真实外部模型供应商仍未验证，不得以本地 Linux 自动测试结果替代；桌面端阶段 5.1 仅同步桥接白名单、薄 API 包装与白名单测试，未新增内容格式/单元 UI 页面，因此未执行新的桌面手工走查。纯文档族（非 HTML/SVG）的损坏/非法 UTF-8 解析失败样本与引擎描述损坏样本未单独构造，当前损坏/拒绝证据由 PDF/ZIP/opaque 与超限预算覆盖；后续格式族（5.2 视频/音频、5.3 模型/骨骼动画）尚未实现。

## 阶段 5.2 实测验收记录（2026-12-24）

2026-12-24 在本地 Linux 完成阶段 5.2 时间媒体适配与验收（应用版本仍为 0.2.0；Core API v0.36、MCP v0.30、设计书 v0.26、实现与交付计划 v0.27；库 schema v20；MCP 工具 21 个与档位 13/15/21 保持不变）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0；本机外部工具 `ffmpeg n9.1` 与 `ffprobe n9.1`。

### 范围

- **Core/API/存储（5.2A/5.2B 已随工作树实现）**：库 schema v19→v20——`timed_media` 容器导入与原始文件包、`timed_tracks`/`media_frames`/`media_checkpoints`、`content_units` 时间列与 `media_index_state`、`transcription` 策略/分析实体；受控 `ffprobe`/`ffmpeg` 探测与 `derived/media-tools.json` 版本缓存（工具缺失/损坏/纯音频/静音/VFR/旋转/SAR 语义）；共享有理数左闭右开采样计划与显示区间映射；`previews.timed` 定时帧条/联络表与缓存重建；`assets.export` `timed_frames`（`shiori-export-timed` v1、`items/{index:04}/timed/frame-{o:04}.png`、清单 `timed_frames`）；`assets.save_as` `scope = "timed"`（FileRefs/FrameMap/Sequence/`derived_from`/重抽核对）；`media_index` 长任务（侧载/内嵌字幕、故事板帧/OCR/视觉采样、音频波形、分段检查点/取消/重启续跑/`force`/工具缺失降级）；`transcription` 30 秒音频分块 WAV 转写与严格响应校验；`content.audition`（WAV 试听/缓存/30 秒上限/8–48 kHz/1–2 声道）；`assets.search` `timed_match`/`timed_matches` 与带时间字段 `content_locations`、`assets.find_similar` 时间参考/媒体帧命中/版本隔离、`admin.media_index.submit`。
- **MCP（工具面保持 21，档位 13/15/21）**：`inspect_content` 增加 `action = "audition"`（映射 `content.audition`，`structuredContent` 为 `ContentAuditionResult` 原样对象，音频 base64 仅在 `structuredContent.data_base64`、文本不回显大对象）并扩展 `inspect`/`units`/`preview` 的轨道、`timed_index`、时间线/时间定位输出；`get_previews` 支持可选 `timed`（`track_id?`、`start_ms`/`end_ms`、`sample_rate_hz{num,den}`、可选 `playback_fps` 提示）与 `kind = filmstrip|contact_sheet`，映射 `previews.timed` + `previews.read`，拒绝候选/序列/帧键混用与非法 kind，文本列出目标时刻/源 PTS/源帧键/轨道；`export_assets` 支持 `spec.mode = "timed_frames"` 与 `spec.timed` 透传并显示 timed 帧数；`find_similar` 参考支持 `track_id`/`time_ms`（候选形式禁止）并展示参考时间与 `timed_match(s)`；`search_assets` 文本卡片展示 `timed_match(s)` 与带轨道/时间的 `content_locations`（无新过滤字段/facet）；`get_job` 展示 `media_index` 阶段/检查点摘要。stdio 与回环 HTTP 工具数一致（`http_transport` 21 工具矩阵继续通过）。
- **CLI**：新增 `content audition`（`--track-id`/`--start-ms`/`--end-ms`/`--duration-ms`/`--sample-rate-hz`/`--channels`/`--inline`/`--output`，文本只输出元数据/缓存键，`--output` 写 WAV，`--json` 按 DTO）、`preview timed`（有理采样率 `--sample-rate-num/--sample-rate-den`、`--playback-fps-num/--playback-fps-den` 提示、`kind`、`--columns`/`--background`/`--inline`/`--output`）、`media index submit`（`--force`/`--wait`）；`content inspect/units/preview` 显示轨道、媒体索引与时间定位；`search`/`find-similar` 文本展示时间命中与定位；`analysis provider set`/`policy get|set`/`preview`/`submit`/`coverage`/`usage` 支持 `transcription`，`switch preview|submit|activate|rollback` 与 `index compare` 对 `transcription` 输出稳定错误说明；`export create --spec` 与 `asset save-as --selection` 透传 timed 规格；`job list --kind media_index` 与 `job get` 展示 `media_index` 结果；`job cancel` 覆盖媒体索引任务。
- **桌面端最小同步**：`apps/desktop/src/core/methods.ts`、`apps/desktop/src-tauri/src/lib.rs` 的 `ALLOWED_METHODS`、`apps/desktop/src/core/api.ts` 薄包装与 `apps/desktop/src/core/methods.test.ts` 加入 `previews.timed`、`content.audition`、`admin.media_index.submit`；未新增时间媒体 UI 页面或手工走查。
- **契约与文档**：`docs/contracts/mcp.md` v0.30（§2.3、§3.1/§3.3/§3.5/§3.6/§3.15/§3.16/§3.21、§4–§9），`docs/IMPLEMENTATION.md` v0.27 同版本补充，`AGENTS.md`、`README.md`、`packaging/release/INSTALL.md` 与 `docs/handbook/03-full.md` 同步阶段 5.2 状态；`scripts/check-versions.mjs`/`package-release.mjs`/`release-smoke.mjs` 工具面保持 21/13/15/21。

### 实测证据

| 项目 | 实测结果与证据 |
|---|---|
| 格式与工具版本 | `content.formats` 返回 `timed_media` 已支持与 `mp4`/`mov`/`webm`/`mkv`/`avi`/`ogg`/`wav`/`mp3`/`flac`/`m4a`/`aac` 格式行，工具列出实际 `ffmpeg n9.1`/`ffprobe n9.1`（`available=true`）；CLI/MCP 两套测试在空 `PATH`（`/nonexistent-shiori-tools`）下启动 Core 时工具为 `available=false`，`mkv` 导入仍成功、`profile.parse_state = tool_missing`、侧载字幕仍索引、源字节可读、`content.audition`/`preview timed` 返回稳定 `tool_missing`、`media_index` 任务 `tool_missing=true`/`status=partial` |
| 合成火花视频与定时预览/导出/另存 | 合成 96 帧 16×16、24 fps（4 秒）视频（`ffv1`）+ 440/660 Hz 音频 + 侧载 SRT；`previews.timed` 在 `[3.200, 3.700)` 秒按 24/1 Hz 生成 12 个目标（`processor = shiori-timed-preview@1`、`track_id = v0`、`frames = s00..s11`、首目标 `target_time_ms = 3200.0`、逐帧含 `source_pts_ticks`/`source_frame_key`/`decode_index`），`contact_sheet` 列数 4；`export timed_frames` 产出 `items/0000/timed/frame-0000.png..frame-0011.png` 与 `manifest.json`（`shiori-export-timed@1`、`timed_frames.plan.target_count = 12`）；`assets.save_as` `scope = "timed"` 生成新 `frame_sequence` 资产：12 个 FileRef（首个 `primary`、其余 `attachment` 顺序 ordinal）、FrameMap `files`、Sequence `default`、`derived_from` 与 `derivation`（`shiori-save-as-timed@1`、完整 `selection`）；24 fps 播放 `total_duration_ms = 500.0`，12 fps 播放同组帧 `total_duration_ms = 1000.0`。证据：Core `phase5_2a` 13 项；CLI `phase5_2::cli_timed_media_end_to_end_preview_export_save_as_audition_transcription`；MCP `phase5_2::phase5_2_timed_preview_export_audition_and_find_similar` |
| 字幕、转写、OCR、画面相似与时间定位检索 | 侧载字幕两段对白（`lantern in the mist`/`another lantern`）检索返回两条 `timed_match(s)`（`hit_basis = subtitle`、`track_id = sub0`、`start_ms = 500/2500`）与带 `track_id`/`start_ms` 的 `content_locations`，CLI/MCP 文本与 JSON 均核对；CLI 本地 stub 转写 provider 将音频片段转为 `transcript_segment`（`track_id = a0`、`text = orchid`），搜索命中 `hit_basis = transcript`，`analysis coverage`/`usage` 记录 `transcription`；Core `phase5_2b` 另覆盖两处对白转写、故事板帧 OCR `signboard`、视觉向量相似检索与两视频轨隔离；试听 `[0,1500)` ms 返回 `audio/wav` 16 kHz 单声道 RIFF/WAVE（MCP 实测 `byte_length = 48078`、HTML-free base64 不入文本、缓存命中同 `cache_key`/`sha256`），`inline=false` 仅返回元数据/缓存键；CLI `--output` 写出 WAV、文本模式不打印 base64 |
| 媒体索引检查点、取消与重启恢复 | Core `phase5_2b`：导入自动入队 `media_index`，任务包含 `subtitles_sidecar`/`frames`/`audio_waveform` 等阶段与 `media_checkpoints`（`partial`/`done`）；运行中取消保留已完成检查点且不写 `done`，再次提交从检查点续跑至 `done`；重复提交同源已完成任务 `reused = true`；`force` 复用活跃任务或原子重置检查点后重跑且单元排序/ID 确定；故障注入中断后重启从检查点恢复；最后音频阶段后取消不误写 `done`。CLI `phase5_2` 验证空 PATH 下 `media index submit --wait` 返回 `media_index` 结果、`job cancel` 对终态任务返回 `already_terminal`、`job list --kind media_index`/`job get` 展示阶段；MCP `phase5_2` 验证 `get_job` 输出 `result: media_index`、阶段/检查点与 `tool_missing=true` |
| 工具缺失/纯音频/静音/VFR/转写失败降级 | 工具缺失路径见上；Core `phase5_2a` 覆盖纯音频无视频轨 `no_video_track`、损坏容器 `failed`、静音视频按画面采样、VFR 显示区间/边缘夹取与多目标同源帧纯函数测试、旋转/SAR 几何函数；Core `phase5_2b` 覆盖静音视频试听 `no_audio_track`、无音轨资产不产生转写单元、转写外部/本地局部性（本地任务外部调用计数 0）、provider 失败/超时/非法响应/响应越界稳定失败且不影响字幕/画面、长文件 30 秒分段与检查点、音频起点 `start_pts` 偏移不变式；MCP/CLI 空 PATH 测试验证 `tool_missing` 下侧载字幕仍可检索/读取且 `content.audition`、`preview timed` 稳定报错；`export timed_frames` 缺 `spec.timed`/携带 `selection` 返回稳定 `invalid_request` |

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 5.2 Core（5.2A+5.2B） | `crates/shiori-core/tests/phase5_2a.rs`（13 项）、`crates/shiori-core/tests/phase5_2b.rs`（13 项） | v18→v19/v19→v20 迁移与备份负向校验/恢复清空懒重建；纯函数采样/映射/几何/VFR；条件 FFmpeg 合成视频导入、轨道、定时预览/导出/另存/交付重抽核对、替换换版与取消清理；侧载字幕、转写、OCR、视觉相似、时间定位检索、试听、字段/资产 ACL、版本/轨道隔离；媒体索引检查点/取消/重启续跑/`force`/幂等/工具缺失/损坏/静音/纯音频降级；转写本地与外部局部性/失败/超时/非法响应/覆盖率/用量/切换拒绝；长文件 30 秒分段与试听上限；时间线 `unit_id`/`time_ms` 过滤；重建清理媒体派生与 GC 覆盖媒体缓存 |
| 阶段 5.2 CLI | `crates/shiori-cli/tests/phase5_2.rs`（2 项） | 真实临时 Core/CLI：空 `PATH` 下 `media index submit --wait`/`job cancel/list/get`、`content formats/inspect/units` 显示工具缺失与侧载字幕、`content audition`/`preview timed` 稳定 `tool_missing`、侧载字幕搜索时间定位、timed export spec 预检错误、`find-similar` 时间参考校验错误、`analysis provider/policy/preview/coverage/usage` 的 `transcription` 与 `switch` 稳定错误；FFmpeg 可用时合成短片导入→媒体索引→`inspect`/`units`/`content preview`→`preview timed`（PNG 与文本）→`content audition` 写 WAV→timed export→save-as 24fps 500ms/12fps 1000ms→侧载字幕搜索→本地 stub 转写批次→`transcript_segment` 单元与转写搜索/覆盖率/用量 |
| 阶段 5.2 MCP | `crates/shiori-mcp/tests/phase5_2.rs`（3 项） | 21 工具与 13/15/21 档位、`get_capabilities.visible_tools`、`get_previews`/`export_assets`/`find_similar`/`inspect_content` 扩展 schema 与适配器校验（缺失采样率、非法 timed kind、候选混用、候选参考带 track、缺失 `start_ms`）；空 PATH 下侧载字幕检索/时间定位、`inspect`/`preview` 时间线与 `tool_missing`、`get_job` 媒体索引结果；FFmpeg 可用时定时预览（帧条/联络表、目标时刻/源 PTS/源帧键）、定时导出任务与 `get_job`、试听元数据/数据/缓存、时间参考错误（越界、非视频轨、未知轨道）与 LD 定时导出文件核对 |
| 21 工具双传输矩阵 | `crates/shiori-mcp/tests/http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation` | 三档 13/15/21；21 个工具 stdio 与 HTTP 响应一致（含 `inspect_content` 扩展后的 `inspect_content`）、隐藏工具 `capability_required`、未知工具、撤销与 SSE 通知 |
| 桌面白名单/薄包装 | `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs`、`api.ts`、`methods.test.ts` | `previews.timed`/`content.audition`/`admin.media_index.submit` 进入前后端一致白名单并有 `methods.test.ts` 用例；提供薄 API 包装（返回 `Params`），未新增时间媒体 UI |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.36、MCP v0.30、设计书 v0.26、实现计划 v0.27、本记录 v0.21；库 schema v20；MCP 工具 21 个（13/15/21） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：494 项，0 失败（`shiori-api` 30；`shiori-core` 327，含 `phase5_2a` 13、`phase5_2b` 13；`shiori-cli` 30，含 `phase5_2` 2；`shiori-desktop` 46；`shiori-mcp` 61，含 `phase5_2` 3）；doc-tests 0 |
| 阶段 5.2 CLI 测试 | `cargo test -p shiori-cli --test phase5_2 --locked` | 2 项通过（FFmpeg 可用时全路径执行；空 `PATH` 覆盖 `tool_missing`） |
| 阶段 5.2 MCP 测试 | `cargo test -p shiori-mcp --test phase5_2 --locked` | 3 项通过（FFmpeg 可用时全路径执行；空 `PATH` 覆盖 `tool_missing`） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 136 项通过（新增阶段 5.2 白名单测试 1 项），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 46 项通过；白名单与 `methods.test.ts` 保持一致 |

### 条件跳过、实测命令与未验证项

- 本地复现命令：`cargo test -p shiori-core --test phase5_2a --locked`、`cargo test -p shiori-core --test phase5_2b --locked`、`cargo test -p shiori-cli --test phase5_2 --locked`、`cargo test -p shiori-mcp --test phase5_2 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`。CLI 典型流程：导入带侧载字幕的合成短片 → `shiori media index submit --asset-id ID --wait --json` → `shiori content inspect --asset-id ID --include-units --json` → `shiori preview timed --asset-id ID --start-ms 3200 --end-ms 3700 --sample-rate-num 24 --sample-rate-den 1 --kind filmstrip --output filmstrip.png --json` → `shiori content audition --asset-id ID --start-ms 0 --end-ms 1500 --output clip.wav --json` → `shiori export create --items ... --target-dir <OUTSIDE> --spec '{"mode":"timed_frames","timed":{"start_ms":3200,"end_ms":3700,"sample_rate_hz":{"num":24,"den":1}}}' --wait --json` → `shiori asset save-as --asset-id ID --selection '{"scope":"timed","timed":{...},"timing":{"fps":24,"loop":true}}' --wait --json` → `shiori search lantern --json` → `shiori analysis submit --task-kind transcription --asset-id ID --wait --json`。
- **条件 FFmpeg 测试说明**：Core/CLI/MCP 的 FFmpeg 用例统一调用 helper；`ffmpeg`/`ffprobe` 可执行时正常执行，缺失时输出稳定 `SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable` 并跳过；设置 `SHIORI_REQUIRE_FFMPEG_TESTS=1` 时缺失直接失败。本机 `ffmpeg`/`ffprobe` 均为 `n9.1`，所有条件用例均实际执行（无跳过）；空 `PATH` 用例通过为 Core 进程设置受限环境验证 `tool_missing` 路径。
- **未验证项（如实标注）**：真实外部模型供应商未调用（转写/语义/OCR/视觉相似均使用本地确定性 stub 或 Core 测试桩）；Windows 原生运行/构建、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制与原生 GUI 交互仍未验证；真实内嵌字幕容器样本（当前 CLI/MCP 使用侧载 SRT，Core 逻辑与响应校验已实现但未构造真实内嵌字幕轨容器样本）、真实旋转/SAR 编码容器样本（当前以纯函数与几何测试覆盖，未构造带 rotation/SAR 元数据的真实容器文件）及真实 VFR 容器样本（当前以帧时间辅助函数测试覆盖）未纳入本机端到端实测；桌面端仅同步白名单、薄 API 包装与白名单测试，未新增时间媒体 UI 页面，因此未执行新的桌面手工走查；阶段 5.3 及之后的完整版能力尚未实现。

## 阶段 5.3 实测验收记录（2026-12-24）

2026-12-24 在本地 Linux 完成阶段 5.3 模型与骨骼动画适配与验收（应用版本仍为 0.2.0；Core API v0.38、MCP v0.31、设计书 v0.28、实现与交付计划 v0.28；库 schema v21；MCP 工具 21 个与档位 13/15/21 保持不变）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0；模型解析与内置渲染均为纯 Rust 实现，不依赖外部 3D/Spine/Live2D 运行时或模型服务。

### 范围

- **Core/API/存储（5.3 Core/API 已随工作树实现）**：库 schema v21 仅将 `asset_classes.model` 更新为 `supported`（备份 v21 校验、恢复清空派生后懒重建、索引重建修复）；`content.formats`/`asset_classes` 登记 `model` 类别与 glTF/GLB、OBJ、Spine 3.8/4.x、Live2D model3 及独立二进制包报告格式 `spine_skel`/`moc3`/`fbx`/`blend`；模型文件包使用既有 FileRef 角色与 `relative_path`，依赖闭合拒绝绝对路径/URL/盘符/`..`，硬依赖缺失逐项错误、软依赖缺失 partial 警告并隔离同批其他包；`model_*`/`spine_*`/`live2d_*` 内容单元与稳定 JSON 路径定位符；内置 `shiori-model-raster@1`（固定 front/right/back/top 正交 z-buffer、平面光照、最近邻贴图）、`shiori-spine-collage@1`（皮肤槽位/附件 atlas 拼贴，不模拟 IK/约束/网格变形）、`shiori-live2d-sheet@1`（贴图页+动作/表情标签，不解码 moc3 姿态）与始终可用的 `shiori-texture-thumb@1` 降级；`previews.model` 选择器/清单 `model` 元数据/缓存与 `previews.read` 重建（`SHIORI_DISABLE_MODEL_RENDERER=1` 降级、`SHIORI_TEST_MODEL_RENDER_FAIL=1` 失败不改权威）；`content.preview kind=model`、`content.inspect` 模型摘要与能力降级、`content.formats` 渲染器可用性；搜索 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group` 过滤与显式 facet（默认 12 项不变）、模型 `content_locations`；换版/历史/导出包复验/备份恢复/索引重建/ACL。
- **MCP（工具面保持 21，档位 13/15/21）**：`get_previews` 增加模型模式（`kind = "model"` 或 `model` 选择器，与 `timed`/候选/序列/帧键互斥；`view`/`views` 与 `time_ms`/`sample_ms` 别名互斥）映射 `previews.model` + `previews.read`，返回 `PreviewManifest.model`、PNG 与资源链接，文本展示 family/渲染器/主渲染器/fallback/规范化 selector/警告/降级原因；`inspect_content` 扩展 `formats` 渲染器能力、`inspect` 模型摘要与 `render_state`（统计/材质/动作/皮肤/表情/动作组/贴图/依赖文本）、`units` 按 `model_*`/`spine_*`/`live2d_*` kind 过滤、`preview` 的 `kind = "model"`/`selector`（`structuredContent` 返回摘要与 `previews[]` 引用、不内嵌图片）；`search_assets` 过滤 schema/校验/透传六个模型字段并在卡片文本输出 `asset_class` 与模型 `content_locations`；`list_facets` 显式字段支持六个模型 facet（默认 12 项保持）；禁用渲染器时存在贴图返回 `shiori-texture-thumb` 降级清单、无贴图返回 `unsupported_type`/`renderer_unavailable`，隐藏模型统一通用 `not_found`；stdio 与回环 HTTP 工具数一致（`http_transport` 21 工具矩阵继续通过）。
- **CLI**：新增 `shiori preview model`（`--view` 可重复/逗号、`--skin`/`--animation`/`--expression`/`--time-ms`/`--background`/`--width`/`--height`/`--columns`/`--inline`/`--output`/`--json`）；`content preview` 支持 `--kind model`、`--selector <JSON_OR_FILE>` 或平铺 `--skin/--animation/--expression/--view/--time-ms` 等；`content formats` 文本展示渲染器可用性/降级，`content inspect` 文本/JSON 展示模型摘要、`render_state`/actions/skins/expressions/materials/textures/dependencies，`content preview` 展示模型摘要与 `previews[]` 引用；`content units --kind` 支持模型单元；`search --filters` 透传模型字段并在文本卡片显示 `asset_class` 与模型 `content_locations`；`preview model --output` 写 PNG 并以 `--json` 返回 manifest（文本不打印 base64）；`export create --spec '{"mode":"source_files"}'` 与 `export get --include-manifest` 复验模型源包。
- **桌面端最小同步**：`apps/desktop/src/core/methods.ts`、`apps/desktop/src-tauri/src/lib.rs` 的 `ALLOWED_METHODS`、`apps/desktop/src/core/api.ts` 薄包装（`previewsModel`）与 `apps/desktop/src/core/methods.test.ts` 加入 `previews.model`；未新增模型 UI 页面或手工走查。
- **契约与文档**：`docs/contracts/mcp.md` v0.31（文头/§2.2/§2.3/§3.1/§3.3/§3.5/§3.21/§4–§9 与变更记录）、`docs/IMPLEMENTATION.md` v0.28 同版本补充、`AGENTS.md`、`README.md`、`packaging/release/INSTALL.md` 与 `docs/handbook/03-full.md` 同步阶段 5.3 状态；`scripts/check-versions.mjs`/`package-release.mjs`/`release-smoke.mjs` 工具面保持 21/13/15/21。

### 支持格式、解析器与渲染器

| 格式 | 类别/子类型 | 支持版本 | 解析器 | 主渲染器 | 能力与限制 |
|---|---|---|---|---|---|
| `gltf_json` | `model` / `gltf` | `2.0` | `shiori-gltf@1` | `shiori-model-raster@1` | 外部 buffer 为硬依赖、缺失贴图为软警告；Draco/meshopt 等扩展仅告警不解析；预览仅基础色与 PNG 贴图光栅化 |
| `glb` | `model` / `gltf` | `2.0` | `shiori-gltf@1` | `shiori-model-raster@1` | 校验 GLB JSON/BIN 块边界、accessor 范围与 buffer 长度；同样不解析 Draco/meshopt |
| `obj` | `model` / `obj` | `wavefront-obj` | `shiori-obj@1` | `shiori-model-raster@1` | 多边形按扇形三角化；支持 PNG `map_Kd`；缺 MTL/贴图为软警告；坏索引跳过并告警 |
| `spine_skeleton` | `model` / `spine` | `3.8`,`4.x` | `shiori-spine-skeleton@1` | `shiori-spine-collage@1` | atlas 描述与页面贴图为硬依赖；缺失 atlas 区域为软警告；按皮肤槽位/附件拼贴，不模拟 IK/约束/网格变形 |
| `live2d_model3` | `model` / `live2d` | `3`,`4` | `shiori-live2d@1` | `shiori-live2d-sheet@1` | moc3 与贴图为硬依赖，表情/动作文件缺失为软警告；moc3 仅校验公共头 magic `MOC3`/版本字节（1–4）/64 字节头部，不解码姿态（0.3.0 复验修正）；预览输出贴图页与动作/表情标签 |
| `spine_skel`/`moc3`/`fbx`/`blend` | `model` | 仅识别/头部报告 | `shiori-spine-skel`/`shiori-moc3`/`shiori-fbx`/`shiori-blend`@1 | 无主渲染器 | `parse=false`、`preview=false`；`content.preview` 返回 `readable=true`、`renderable=false`、`render_state.state="unsupported"`/`reason="unsupported_format"`；包内有贴图时可作 `texture_thumb` 降级；专用运行时加载未验证 |
| 降级渲染器 | `model` | — | — | `shiori-texture-thumb@1` | 始终可用；`SHIORI_DISABLE_MODEL_RENDERER=1` 或主渲染不可用且存在贴图时输出贴图缩略清单（`model.fallback="texture_thumb"`、保留 `primary_renderer`） |

### 实测证据

| 项目 | 实测结果与证据 |
|---|---|
| 合成 glTF/GLB/OBJ 导入、解析、单元与预览缓存 | Core `phase5_3::gltf_glb_obj_import_preview_units_and_cache`：glTF 2.0（含外部 PNG、skin `hero_rig`、animation `idle`）、GLB（内嵌 BIN 与 PNG）、OBJ+MTL+贴图导入为 `model`（`frame_map.mode = none`）；`content.formats` 返回 `model` 支持与渲染器；`content.inspect` 统计 `family=3d`、`vertex_count=4`、`triangle_count=4`、`node_count=2`、`material_count=1`、`texture_count=1`、`skin_count=1`、`animation_count=1`、包围盒与 `model_node`/`model_mesh`/`model_material`/`model_texture`/`model_skin`/`model_animation` 单元；`previews.model` 多视图清单 `shiori-model-raster@1`、`previews.read` 缓存读取与重建一致、重复渲染同 PNG/帧像素摘要。CLI `phase5_3` 与 MCP `phase5_3` 另验证 `content formats/inspect/units/preview`、`preview model --output` PNG 尺寸与 manifest、MCP 模型模式 PNG/资源链接与选择器规范化 |
| Spine 与 Live2D 导入、单元、选择器与降级 | Core `phase5_3::spine_and_live2d_import_units_previews_and_selectors`：Spine 4.2 合成骨架含 2 bone/2 slot/2 skin（`default`/`alt`）与 2 animation（`idle`/`walk`），atlas 多页与重复区域名生成 `duplicate_region_name` 警告；`spine_bone`/`spine_slot`/`spine_skin`/`spine_attachment`/`spine_animation` 单元与定位符（`skin_index`/`slot_index`/`attachment_index`）可读；默认与 `alt` 皮肤、`walk@250ms` 选择器生成不同缓存与清单；未知皮肤 `selector.skin`/`unknown_selector_value`、非适用字段 `selector.expression`/`selector_not_supported`。Live2D model3 合成包含真实布局 MOC3 头（magic/版本/64 字节头部 + 不透明负载）、2 贴图、表情 `happy`/`sad` 与动作组 `Idle`/`Tap`，生成 `live2d_texture`/`live2d_motion`/`live2d_expression` 单元；预览按贴图页拼贴并写入 `model.labels`。MCP `phase5_3` 与 CLI `phase5_3` 覆盖 Spine 选择器别名（`--view`/`--time-ms`、`--skin`/`--animation`）与文本/JSON 输出 |
| 模型检索、facet、内容定位与 ACL | Core `phase5_3::model_search_content_locations_filters_facets_and_acl`：按 `walk`/`happy`/`hero_mat`/`hero_quad` 命名或动作/材质/网格检索返回对应模型与 `content_locations`（`spine_animation /animations/1`、`live2d_expression`、`model_material`）；`model_family`（`3d`/`spine`/`live2d`）、`model_action`（`idle`=3、`walk`）、`model_skin`（`hero_rig`/`alt`）、`model_expression`（`happy`）、`model_material`（`hero_mat`）、`model_motion_group`（`Tap`）过滤与未知事实排除；显式六项 facet 计数及非模型 `unknown_count`，默认 facet 仍 12 项且不含 `model_*`；仅允许文档资产的访问规则主体检索/facet/`inspect`/`previews.model`/`content.preview` 隐藏模型（`not_found` 通用消息）。CLI `phase5_3` 验证 `search --filters` 与文本 `asset_class`/`kind=spine_animation`；MCP `phase5_3` 验证 `search_assets`+`list_facets` 与隐藏模型 `not_found` |
| 换版、历史、导出复验与备份恢复 | Core `phase5_3::model_replace_content_texture_and_animation_versions`：仅替换贴图与仅改变动画描述均产生新版本、旧版本预览/单元仍按旧 FileRef 读取、换版前缓存失效/新缓存生成；`model_export_package_roundtrip_preserves_roles_hashes_and_preview`：Spine 源包导出保留 4 个 FileRef 的角色/ordinal/相对路径/哈希，清单处理器 `shiori-export-package`，复导入新库后统计/单元计数/预览 PNG 字节与像素摘要一致；`model_duplicate_texture_basenames_resolve_by_path_and_role_ordinal` 验证同名贴图按包内路径与 role/ordinal 解析；`schema_v20_to_v21_migration_backup_restore_lazy_rebuild_and_index_rebuild` 验证 v20→v21 迁移、备份负向校验、恢复清空派生后懒重建与索引重建恢复检索/预览。CLI `phase5_3` 通过真实 CLI 导出 Spine 源包 → `export get --include-manifest` 核对 `source_files`/角色/哈希 → 复导入并比较 `file_refs` 哈希、`profile.statistics` 与确定性预览 PNG 字节 |
| 依赖缺失、坏几何、二进制包与降级 | Core `phase5_3::model_dependencies_missing_soft_partial_paths_and_versions` 覆盖缺失硬/软依赖（逐项 `missing_dependency`、partial 警告与同批隔离）及路径穿越/不支持版本；`model_bad_geometry_limits_duplicates_and_unsupported_extensions` 覆盖坏几何截断/结构预算/同名 `#<n>`/`model_geometry_truncated`/`content_limit_exceeded` 与 Draco 扩展告警；`model_binary_package_reports_and_opaque_unknown` 覆盖 `spine_skel`/`moc3`/`fbx`/`blend` 头部报告、`readable=true`/`renderable=false`、未知格式 opaque，以及二进制模型包带 PNG 贴图时 `texture_files`/`texture_count`、`render_state.fallback=shiori-texture-thumb` 与 `content.preview`/`previews.model` 降级一致（0.3.0 复验补充）；`model_renderer_disabled_fallback_and_readable_degradation` 与 `model_render_failure_keeps_authority_and_reports_failed_state` 覆盖 `SHIORI_DISABLE_MODEL_RENDERER=1` 贴图降级/无贴图 capability 错误与 `SHIORI_TEST_MODEL_RENDER_FAIL=1` 不改权威。审查修复补充用例：`model_dependency_paths_are_strict_and_texture_units_search_by_path`（依赖仅接受精确包内路径/描述父目录拼接，禁止 basename 兜底；贴图单元文本含相对路径并按路径检索）、`spine_bone_cycle_and_atlas_region_bounds_validation`（Spine 父级环与 atlas 区域越界告警）、`disabled_model_fallback_validates_selector_values`（降级渲染仍校验未知皮肤/动作/表情）、`model_cached_primary_preview_refuses_rebuild_when_renderer_disabled`（禁用渲染器时 `previews.read` 重建主渲染清单返回 `renderer_unavailable`）、`model_missing_textures_without_geometry_do_not_claim_fallback`（缺失/无效贴图且无几何不声称 fallback）、`model_text_and_texture_budgets`（GLB/MTL/atlas 文本预算、聚合贴图像素预算与索引值截断）、`model_content_preview_pause_and_internal_errors`（派生暂停返回 `conflict`/`derived_paused`）、`previews_get_model_capability_reflects_disabled_renderer`（`previews.get` 模型错误能力反映动态渲染器状态）与 `restored_search_repairs_content_without_inspect`（恢复后协调器与检索/facet 锁外修复缺失内容）。CLI `phase5_3` 与 MCP `phase5_3` 在禁用渲染器环境启动 Core，验证 `content.formats` 渲染器 `available=false fallback=shiori-texture-thumb`、`inspect` `preview_state=partial`/`renderable=false`/`render_state.reason=renderer_disabled`、`get_previews`/`preview model` 返回 `shiori-texture-thumb` 降级 PNG 与 `model_renderer_fallback`、无贴图 OBJ 返回 `unsupported_type`/`renderer_unavailable` 且 `content.preview` 仍返回摘要/空 `previews` |

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 5.3 Core | `crates/shiori-core/tests/phase5_3.rs`（21 项） | 合成 glTF/GLB/OBJ、Spine/Live2D 全链路解析/单元/选择器/缓存；模型检索/facet/内容定位/ACL；仅换贴图/仅改动作与历史版本；硬/软依赖（精确包内路径）、路径穿越、不支持版本、坏几何/截断/文本与贴图像素预算/同名 `#<n>`/扩展降级、Spine 父级环与 atlas 越界；独立二进制包与 opaque、缺贴图不声称 fallback；禁用渲染器降级（含选择器校验、缓存主预览重建拒绝）与渲染失败；内容预览派生暂停；`previews.get` 动态能力；导出包 roundtrip；v20→v21 迁移/备份负向与恢复懒重建/索引重建（含恢复后无 inspect 的检索修复）；同名贴图 role/ordinal；贴图单元按路径检索 |
| 阶段 5.3 CLI | `crates/shiori-cli/tests/phase5_3.rs`（2 项） | 真实临时 Core/CLI：合成 glTF/Spine/OBJ+MTL 导入 → `content formats/inspect/units` → `content preview --kind model/--selector/平铺选择器` → `preview model --output` PNG 与 manifest → `search` 模型过滤与内容定位 → 源包 `export create --mode source_files`/`export get`/复导入哈希与预览字节；禁用渲染器 Core 下 `formats/inspect/preview model/content preview` 降级与无贴图 `unsupported_type`/`renderer_unavailable` 错误 |
| 阶段 5.3 MCP | `crates/shiori-mcp/tests/phase5_3.rs`（3 项） | 21 工具与 13/15/21 档位不变、模型 schema/校验（模式互斥、别名互斥、缺失字段/类型/枚举错误）；glTF/Spine/Live2D 模型 `inspect`/`units`/`preview`/`get_previews` 模型模式 PNG/资源链接/选择器规范化；`search_assets` 过滤与模型 `content_locations`；`list_facets` 显式六字段/默认 12 项；隐藏模型 ACL 统一 `not_found`；禁用渲染器贴图降级与无贴图 capability 错误 |
| 21 工具双传输矩阵 | `crates/shiori-mcp/tests/http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation` | 三档 13/15/21；21 个工具 stdio 与 HTTP 响应一致（含模型参数扩展后的 `get_previews`/`inspect_content`/`search_assets`/`list_facets`）、隐藏工具 `capability_required`、未知工具、撤销与 SSE 通知 |
| 桌面白名单/薄包装 | `apps/desktop/src/core/methods.ts`、`src-tauri/src/lib.rs`、`api.ts`、`methods.test.ts` | `previews.model` 进入前后端一致白名单并有 `methods.test.ts` 用例；提供薄 API 包装 `previewsModel`（返回 `Params`），未新增模型 UI |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，37 项检查全部通过；应用版本 0.2.0；Core API v0.38、MCP v0.31、设计书 v0.28、实现计划 v0.28、本记录 v0.22；库 schema v21；MCP 工具 21 个（13/15/21） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：520 项，0 失败（`shiori-api` 30；`shiori-core` 348，含 `phase5_3` 21；`shiori-cli` 32，含 `phase5_3` 2；`shiori-desktop` 46；`shiori-mcp` 64，含 `phase5_3` 3）；doc-tests 0 |
| 阶段 5.3 CLI 测试 | `cargo test -p shiori-cli --test phase5_3 --locked` | 2 项通过（正常与禁用渲染器场景） |
| 阶段 5.3 MCP 测试 | `cargo test -p shiori-mcp --test phase5_3 --locked` | 3 项通过（工具面/校验、模型全链路/ACL、禁用渲染器降级） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 137 项通过（新增阶段 5.3 白名单测试 1 项），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 46 项通过；白名单与 `methods.test.ts` 保持一致 |

### 复现命令、限制与未验证项

- 本地复现命令：`cargo test -p shiori-core --test phase5_3 --locked`、`cargo test -p shiori-cli --test phase5_3 --locked`、`cargo test -p shiori-mcp --test phase5_3 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`。CLI 典型流程：导入 glTF/Spine/OBJ 模型文件包 → `shiori content formats --json` → `shiori content inspect --asset-id ID --include-units --json` → `shiori content units --asset-id ID --kind model_node --json` → `shiori content preview --asset-id ID --kind model --selector '{"views":["front"],"width":64,"height":64}' --json` → `shiori preview model --asset-id ID --view front --width 64 --height 64 --output model.png --json` → `shiori search --filters '{"model_family":"spine","model_action":"walk"}' --json` → `shiori export create --items '[{"asset_id":"ID"}]' --target-dir <OUTSIDE> --spec '{"mode":"source_files"}' --wait --json` → `shiori export get --delivery-id ID --include-manifest --json`；禁用渲染器场景在启动 Core 时设置 `SHIORI_DISABLE_MODEL_RENDERER=1`。
- **限制（如实标注）**：内置模型预览为确定性合成/光栅/拼贴渲染，不等同于完整 3D/Spine/Live2D 运行时：Spine 不模拟 IK/约束/网格变形，Live2D 不解码 moc3 姿态，OBJ/glTF 仅基础色与 PNG 贴图；Draco/meshopt 压缩几何与专用骨骼网格变形不在内置解析范围，仅作为告警报告；`spine_skel`/`moc3`/`fbx`/`blend` 仅识别与头部报告，不能解析完整结构或生成主渲染预览。
- **未验证项**：真实 3D/Spine/Live2D 游戏引擎或专用运行时加载导出包未执行（仅核对包内文件角色/相对路径/哈希与内建预览复现）；模型视觉向量/语义检索与跨模态重排未在阶段 5.3 新增，仅使用内容单元词法检索与结构性过滤/facet；真实外部模型供应商未调用；Windows 原生运行/构建、Arch 实机安装、GitHub Actions 实跑与发布版桌面二进制仍未验证；桌面端仅同步 `previews.model` 白名单、薄 API 包装与白名单测试，未新增模型 UI 页面，未执行新的桌面手工走查；阶段 6.x 及之后的完整版能力尚未实现。

## 阶段 6.1 实测验收记录（2026-12-24）

2026-12-24 在本地 Linux 完成阶段 6.1 多库协调与跨库移动适配与验收（应用版本仍为 0.2.0；Core API v0.39、MCP v0.32、设计书 v0.29、实现与交付计划 v0.29；库 schema v22；MCP 工具 21 个与档位 13/15/21 保持不变）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0。跨库测试启动两个真实独立 `shiori-core` 进程与临时库，不使用 mock 存储或权限。

### 范围

- **Core/API/存储（6.1 已随工作树实现）**：库 schema v22 新增 `transfer_receipts` 回执表（export/import、peer library、asset、版本/修订/摘要、state `exported`/`imported`/`finalized`、detail/时间戳），备份 v22 校验表/列/行完整性并保留回执、恢复不随派生清理；仅 admin 的 `admin.transfer.preflight/export/import/finalize/status`；自包含包 `transfer.json`（schema_version=1）+ `blobs/<sha256>`、路径安全与原子发布、`package_digest` 绑定规范化清单与 Blob、清单/版本/帧结构/权利/路径校验与防篡改、幂等重放与异参冲突、`asset_id_exists`/`placement_conflict`/`placement_override`/`source_changed`、目标先接收校验后源移入回收站并保留版本/Blob/恢复、两端事件与审计。
- **协调器**：`crates/shiori-hub` 状态目录 `--hub-dir`/`SHIORI_HUB_DIR` 与原子 JSON 状态（目录 0700、文件 0600，审计上限 500）、库注册/探测/离线、别名与库 ID 解析、默认 AI 主体 `shiori-hub` 可配置；跨库检索按库排名 RRF `weight/(60+rank)`（不比较不同模型空间原始分数、标注 `mixed_model_spaces`）、`assets.get` FileRef `(role, ordinal, blob_sha256, size_bytes)` 内容指纹去重（忽略文件名/相对路径，`duplicate_sources`/`shared_version_id`）、绑定查询/过滤/limit/库集合/主体与各库 `index_generation` 的签名游标（`cursor_mismatch`/`index_generation_changed`/`library_offline`）、离线 `coverage` 与全部离线空结果、路由读取返回原库结果与 `library_id`/`library_alias`/`library_name`；`plan`/`commit`（`--stop-after export|import|finalize`）/`resume`（单条或 `--all`）/`status`/`list` 状态机与 hub 审计。
- **CLI**：`shiori hub library add/list/remove/probe`、`hub search`（`--filters`/`--filters-file`/`--library`/`--limit`/`--cursor`/`--principal-kind`/`--principal-id`）、`hub asset get`、`hub preview get/read`、`hub content read/inspect`、`hub transfer plan/commit/status/resume/list`；全局 `--hub-dir`/`--json`，错误以稳定码/原因文本非零退出；输出不含 Core 令牌、会话令牌或秘密值。
- **桌面端最小同步**：`admin.transfer.*` 白名单/薄包装/白名单测试（上一轮已有）之外，新增只读“素材库 > 多库”标签：经 Tauri 命令 `hub_libraries`/`hub_search` 使用 `shiori-hub` 读取 Hub 状态目录（仅来自 `SHIORI_HUB_DIR`/平台默认，不接受 WebView 传入路径），展示已注册库在线/离线/身份核对/schema/权重/运行时，并跨库检索展示来源库、重复来源、共享版本、覆盖说明和离线库错误；不提供库注册、Hub 目录选择或跨库移动 UI，不新增任意 shell/文件访问能力。
- **MCP**：工具面保持 21 个与档位 13/15/21，不新增多库工具；MCP 仍为单库绑定（库目录/运行时身份校验），跨库操作由 `shiori-hub`/CLI/桌面只读视图提供；`shiori-api` 新增 transfer 方法与事件不影响现有 MCP 工具 schema/错误语义，MCP 全量测试与双传输 21 工具矩阵继续通过。
- **适配修复**：验收补测确认并按设计修正两处：跨库内容指纹纳入 FileRef `size_bytes`；Core export 回执 detail 记录 `exported_at`，包目录缺失时按回执重建保留原 `exported_at` 与 `package_digest`，避免跨秒重建出现 `source_changed` 摘要漂移。

### 实测证据

| 项目 | 实测结果与证据 |
|---|---|
| 多库注册/探测/离线覆盖与 CLI 行为 | CLI `phase6_1::hub_library_probe_cross_search_dedup_paging_and_routing`：注册 alpha(1.0)/beta(0.5) 后 `library list/probe` 返回在线、schema v22、`matches_registration=true`；重复别名 `alias_exists`、重复库 ID `library_id_exists`、运行时与库目录不符 `library_mismatch`；`--hub-dir` 与 `SHIORI_HUB_DIR` 均解析同一状态；无令牌/秘密出现在 JSON/文本输出。beta 停止后 `probe` 报告离线且注册保留，跨库检索返回 alpha 结果并标注 `coverage.partial=true`、`offline=1`、`truncation_reasons=["offline_libraries"]` 与离线库错误；alpha 也停止后全部离线返回空结果、`online=0`/`offline=2` 与 `all_libraries_offline`，不伪造结果；重启后恢复在线并可按别名移除/重复移除返回 `unknown_library` |
| 跨库检索 RRF、去重与分页索引代次 | 同查询下同名不同内容（各库 `Shared Name`）保留为两张卡且 `duplicate_sources` 为空；不同名相同内容合并为一张代表，`duplicate_sources` 携带另一库资产/版本/标题/库内排名/分数，`shared_version_id=false`；不同权重下 alpha(1.0) 排 beta(0.5) 前且分数更高；多库结果 `notes` 含 `hub_rrf_merge` 与 `mixed_model_spaces`；7 条分页结果按 limit=2 分 4 页取完无重复/遗漏，`next_cursor` 最后一页为空；换查询/limit/库集合复用游标返回 `cursor_mismatch`；取得游标后修订 alpha 权利使索引代次变化，复用旧游标返回 `index_generation_changed` |
| 路由读取与可见性/离线错误 | `hub asset get`/`preview get`/`preview read`/`content read`/`content inspect` 均返回 `library_id`/`library_alias` 与原库结果；`preview read --output` 写出 PNG（签名校验），`content read --output` 与 alpha 原始导入字节完全一致；`content inspect` 返回原库 profile；从 beta 路由读取 alpha 的资产返回 `not_found`（隐藏/不存在不泄露）；离线库路由返回 `library_offline` |
| transfer plan 与三种中断/恢复 | CLI `phase6_1::hub_transfer_plan_commit_interrupt_resume_conflicts_and_audits`：`plan` 不写 Core 回执/包目录、源资产保持 active，返回 ready/版本/位置/步骤；`--stop-after export` 后源回执 `exported`、目标无资产、包含 `transfer.json`+`blobs`、源 active；模拟 hub 状态未保存（回退为 planned/清空步骤与摘要）后 `resume` 校对源回执并完成 export/import/finalize，`verified=true`、两端回执摘要一致、源 trashed、目标 active 且版本/元数据一致；重复 `resume`/`commit` 幂等不重复副作用；目标离线时 `commit` 在 import 失败保留 exported 状态与 `last_error.step=import`，`resume --all` 只恢复未完成项；`--stop-after import` 后两端 active、源回执 exported、目标回执 imported，且同版本/同内容跨库检索合并并标注 `shared_version_id=true`；模拟导入后 hub 状态丢失且源离线时 `resume` 保留 imported 状态并报 `library_offline`/finalize，源重启后完成且保持 `/art/free` 覆盖位置 |
| 冲突、包校验、幂等、源恢复与两端审计 | `plan` 对目标位置被占用返回 `placement_conflict` 且 ready=false，直接 `commit` 返回 `plan_blocked` 且无副作用；`--placement /art/free` 覆盖后成功。`phase6_1::hub_transfer_package_validation_failure_and_source_restore`：篡改包内 Blob 字节后 `commit` 在 import 阶段返回 `blob_digest_mismatch`，状态保持 exported、`last_error.step=import`、目标无资产、源 active；删除损坏包目录后 `commit` 按 export 回执重建包（`exported_at`/`package_digest` 与原包一致）并完成，重放仍 completed/verified；`asset restore` 将源资产恢复为 active、当前版本不变，`hub content read` 仍读到原始 Blob 字节，目标副本保持 active。源导出后修改元数据：`commit`/`resume` 在 finalize 返回 `source_changed`（保留期望/当前），状态保持 imported、源/目标 active、`verified=null`。审计：源 `admin.transfer.export` 4 条、目标 `admin.transfer.import` 4 条、finalize ≥3 条；hub 审计含 `library.add`、`transfer.plan`、`transfer.export`、`transfer.import`、`transfer.finalize`；`transfer list` 返回全部记录；源离线时 completed 状态仍保留且 `verified=null` |
| schema v22 迁移与备份回执 | Core `phase6_1` 9 项：v21→v22 迁移与 v22 备份表/列/行校验（方向/状态配对、摘要格式、详情 JSON）及恢复保留 `transfer_receipts`；transfer export/import/finalize 全流程保留资产/版本/FrameMap/元数据/关系/集合/权利并恢复源；冲突/位置/`source_changed`/陈旧操作；模型文件包跨库保留 FileRef 角色/版本与懒派生；包复用/回执缺失恢复/包缺失按回执重建。既有 Core/CLI 迁移与备份测试断言同步至 v22 |
| 桌面只读多库视图与桥接 | `src-tauri/src/hub.rs` 新增 `hub_libraries`/`hub_search`（`spawn_blocking`，HubError→ApiError 映射保留 `hub_code`/`reason`/详情；Hub 目录仅 `SHIORI_HUB_DIR`/平台默认）；Rust 2 项测试覆盖空状态/注册库离线探测与错误码详情；`core/hub.ts` + `hub.test.ts` 4 项覆盖库标题、覆盖摘要、RRF/多模型空间/离线/上限说明与结果来源库标签；`LibraryHubTab.vue` 接入“素材库 > 多库”标签，展示库列表并跨库检索；前端 142 项与构建通过 |
| CLI 帮助/输出/错误 | `shiori --help`、`hub --help`、`hub library/search/asset/preview/content/transfer --help` 列出全部子命令与参数（含 `hub content inspect`、`--stop-after`、`--hub-dir`、`--json`）；测试校验 JSON 输出可解析、失败命令退出非零且 stderr 含稳定错误码/原因（`alias_exists`/`library_id_exists`/`library_mismatch`/`cursor_mismatch`/`index_generation_changed`/`not_found`/`library_offline`/`plan_blocked`/`source_changed`/`blob_digest_mismatch`/`unknown_library`）；Hub 状态文件不包含管理员/会话令牌或秘密，CLI 输出仅含路径/ID/摘要/错误信息 |

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 6.1 Core | `crates/shiori-core/tests/phase6_1.rs`（9 项；交付时 5 项） | v21→v22 迁移与 v22 备份回执校验/保留；export/import/finalize 资产身份/版本历史/元数据/关系/集合/权利/源回收站恢复；位置冲突/`source_changed`/陈旧操作/幂等；模型文件包 FileRef 与懒派生；包复用与缺失包按回执重建 |
| 阶段 6.1 Hub 单元 | `crates/shiori-hub/src/{state,search}.rs`（4 项） | 状态原子保存/权限与审计上限；游标签名/篡改/版本校验；RRF 加权/确定性同分/内容指纹忽略文件名且区分大小 |
| 阶段 6.1 CLI | `crates/shiori-cli/tests/phase6_1.rs`（10 项；交付时 4 项） | 真实双 Core 与 CLI 帮助/参数校验：注册/探测/身份冲突/离线覆盖/全部离线/状态文件无令牌；RRF 权重与 `mixed_model_spaces`；同名不同内容/不同名相同内容/共享版本/分页/游标不匹配/索引代次冲突；路由读取检查；transfer plan/三种中断/resume/状态未保存/位置冲突与覆盖/`source_changed`/包篡改与按回执重建/幂等/源恢复/两端与 hub 审计；`SHIORI_HUB_DIR` |
| 桌面 Rust | `cargo test -p shiori-desktop --locked`（48 项，含新增 2 项） | Hub 状态读取（空/离线/字段）、HubError→ApiError 映射；既有 Core 生命周期/上传/MCP HTTP/白名单测试 |
| 前端 | `pnpm --dir apps/desktop test`（142 项，含新增 4 项）与 `build` | Hub 展示辅助（标题/覆盖/说明/来源库）；既有白名单/流程/组件逻辑；`vue-tsc --noEmit` 与 Vite 构建 |
| MCP 回归 | `cargo test -p shiori-mcp --locked`（含 `http_transport.rs::http_and_stdio_21_tool_matrix_permissions_idempotency_revocation`） | 工具 21 与档位 13/15/21 不变、stdio/HTTP 一致、transfer 新方法与事件不破坏现有工具 |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查全部通过（含新增 `shiori-hub` workspace 成员）；应用版本 0.2.0；Core API v0.39、MCP v0.32、设计书 v0.29、实现计划 v0.29、本记录 v0.23；库 schema v22；MCP 工具 21 个（13/15/21） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：535 项，0 失败（`shiori-api` 30；`shiori-core` 353，含 `phase6_1` 5；`shiori-hub` 4；`shiori-cli` 36，含 `phase6_1` 4；`shiori-desktop` 48，含 Hub 2；`shiori-mcp` 64）；doc-tests 0 |
| 阶段 6.1 专项 | `cargo test -p shiori-hub --locked`；`cargo test -p shiori-cli --test phase6_1 --locked` | Hub 11 项通过；CLI 10 项通过（复验时计数；真实双 Core 与 CLI 帮助/参数校验） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 142 项通过（新增 4 项 Hub 展示辅助），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 48 项通过（新增 2 项 Hub 状态/错误映射） |

### 复现命令、限制与未验证项

- 本地复现命令：`cargo test -p shiori-core --test phase6_1 --locked`、`cargo test -p shiori-hub --locked`、`cargo test -p shiori-cli --test phase6_1 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`、`cargo test -p shiori-desktop --locked`。CLI 典型流程：用独立运行时目录启动两个 Core → `shiori --hub-dir <HUB> hub library add --alias a --library <LIB_A> --runtime-dir <RT_A>`（以及 b）→ `hub library probe` → `hub search <词> --library a --library b --json` → `hub asset get/preview get/preview read/content read/content inspect --library a ...` → `hub transfer plan --source a --target b --asset-id <ID> --json` → `hub transfer commit --transfer-id <TID> --stop-after export --json` → `hub transfer resume --transfer-id <TID> --json` → `hub transfer status/list`。
- **限制（如实标注）**：不同模型空间合并只验证了跨库 RRF 加权排序与 `mixed_model_spaces`/`hub_rrf_merge` 说明（测试库未真正配置两套不同向量模型空间的向量检索），未执行真实异模型空间召回质量对比；跨库检索只返回资产级结果卡，不提供跨库帧级/候选集聚合；`shiori-hub` 为本地同步协调器（逐个库顺序调用），未做大规模库数量/并发性能基准。
- **桌面范围（如实标注）**：新增的“素材库 > 多库”为非破坏性只读标签，展示已注册库在线/离线/身份/schema、权重与运行时，并可跨库检索结果来源库/重复来源/覆盖说明；未实现 Hub 目录/库注册表单、跨库移动 UI、结果卡预览/内容路由（仍回到来源库或使用 CLI `hub asset/preview/content`），也未执行真实图形桌面下的多库手工点击走查；未引入任意 shell/文件访问，Tauri 能力边界保持最小。
- **未验证项**：Windows 原生构建/运行、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制与真实外部模型仍未验证；阶段 6.2 远程多租户与 6.3 实时协作已实现（各自记录见下文阶段 6.2/6.3），阶段 7 联合验收见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)；MCP 仍为单库绑定（未新增多库 MCP 工具，系契约与安全边界决定，避免在未定义多库会话路由契约前扩展工具面）。

## 阶段 6.2 实测验收记录（2026-12-24）

2026-12-24 在本地 Linux 完成阶段 6.2（6.2A 远程部署/多租户/主机接管与 6.2B 独立只读检索服务）适配与验收（应用版本仍为 0.2.0；Core API v0.43、MCP v0.34、设计书 v0.34、实现与交付计划 v0.32；库 schema 保持 v22；MCP 工具 21 个与档位 13/15/21 保持不变）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0。测试启动真实独立 `shiori-core`、临时库、环回 TCP 与被测 `shiori-search` 子进程/恶意假服务，不使用 mock 存储或权限。

### 范围

- **租户归属与 Core 远程传输（6.2A）**：`settings.tenant_id` 与仅 admin 的 `admin.tenant.get`/`set`/`ensure`/`stats`；`admin.server.info` 附加可选租户与监听地址；可选 `--data-listen`/`--admin-listen` 环回 TCP（实际地址写入运行时 `data.tcp`/`admin.tcp` 私有描述符、关闭清理），默认仅字面量环回，非环回须显式 `SHIORI_ALLOW_REMOTE_BIND=1`（Core 不内置 TLS）；TCP 通道禁止匿名 `session.open`（`tcp_bootstrap_disabled`），Hub 经 admin 签发委托会话后访问 data TCP；连接上限/空闲超时/写超时与排空关闭；`shiori core start/restart/upgrade` 保留监听并在原监听非环回时向后继 Core 传递显式开关。
- **Hub 租户、配额、隔离与远程协调**：`shiori-hub` 库/传输/审计携带租户、租户配额（`max_libraries`/`max_transfer_bytes`）、全部命令按租户过滤与跨租户不可见/拒绝、跨租户全局重复注册检查、每次使用前复核 Core 库标识/路径/租户；库注册支持 TCP 地址/描述符与 env/file/default 令牌来源（令牌值不落状态、日志、输出与错误）；`max_libraries` 在状态写入锁内复核、`max_transfer_bytes` 在 plan/commit/resume/步骤状态修改锁内复核；缺失 `total_size_bytes` 重算或拒绝；CLI 全局 `--tenant`、`hub tenant list/get/set-quota`、`hub library add` 传输参数与 `hub library failover`。
- **主机接管与单租户恢复**：`library failover` 必须证明旧写权已释放（在线旧 Core 先校验身份再 `admin.shutdown`，等待明确 `connection_refused` 或本地 `endpoint_missing` 且本地 `core.lock` 可独占取得；超时/不可达/目录缺失/锁仍持有返回 `write_ownership_unverified`，不提供绕过开关）；随后验证新 Core 库标识、租户、schema、路径与 data 会话实例身份，成功后原子更新注册并写含租户与 RFC3339 时间的 `library.failover` 审计，失败不改注册；单租户备份恢复到新路径后由新实例接管，其他租户读写与查询持续可用。
- **独立只读检索服务（6.2B）**：Core 物化 `<library>/derived/search_service/snapshot.json` schema v2（按字段分段并含 `ocr_content`、写前文档/字节上限、私有目录 0700/文件 0600、原子写）；`shiori-search --snapshot PATH --listen IP:PORT [--ready-file FILE] [--shutdown-on-stdin-eof]` 仅读快照、仅字面量环回、单行 NDJSON、逐候选 `(asset_id, version_id)` 与字段掩码、原请求级总时限/写超时/4 MiB/并发槽位/稳定错误、按文件指纹锁外缓存与跨平台优雅关闭，不打开 `catalog.db`/Blob；仅 admin 的 `admin.search_service.get/set/sync` 配置/同步（默认关闭、回环 endpoint 校验、`SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1` 非环回开关每次查询/同步复核、幂等/审计/`search_service.changed`）；`assets.search` 在可见候选与可读字段上调用服务并严格复核响应（库标识/代次/候选范围/当前版本/ACL/字段/OCR/`matched_terms`/计数/截断一致性），非法/超时/坏协议/超大/截断/复核不一致/非环回不允许时降级进程内词法路径并在 `retrieval.search_service`/`notes` 说明；备份/恢复保留配置并清空派生快照，查询或同步按需重建。
- **CLI/MCP/桌面与发布适配**：CLI 新增 `shiori search-service get|set|sync`（`get`/`sync` 支持 `--json`，`set --enabled true|false --endpoint ADDR --idempotency-key`，输出稳定键值与结果，错误非零且不泄露内容/路径），帮助补充 `--data-listen`/`--admin-listen`/`SHIORI_ALLOW_REMOTE_BIND` 与 `SHIORI_ALLOW_REMOTE_SEARCH_SERVICE`；桌面管理通道白名单/薄包装同步 `admin.tenant.ensure` 与 `admin.search_service.get/set/sync`，设置“系统与诊断”新增只读搜索服务配置/快照状态卡片；MCP 工具面保持 21 个与档位 13/15/21（不新增工具）；`shiori-search` 已纳入发布归档、Arch 包、安装说明与冒烟脚本。

### 实测证据

| 项目 | 实测结果与证据 |
|---|---|
| 租户归属、ensure、配额与跨租户隔离 | Core `phase6_2a::tenant_get_set_validation_idempotency_audit_and_backup_restore`、`tenant_ensure_is_atomic_idempotent_and_rejects_rebind` 验证租户值校验/幂等/同值不重复审计事件/并发 ensure 单胜者与 `tenant_mismatch`/备份恢复保留；CLI `phase6_2::tenant_isolation_quota_tcp_transport_and_tenant_management` 启动两个真实独立 Core 与 Hub，验证同名库/同名资产/同查询按租户隔离、`max_libraries`/`max_transfer_bytes` 配额与跨租户 `out_of_scope`/`not_found`、全局重复运行时目录拒绝（`cross_tenant_duplicate_runtime_dir_is_rejected`）、并发添加单胜者与改绑后阻断 Hub 操作、`hub tenant list/get/set-quota` 输出不含令牌；Hub 单元 `registration_conflicts_reject_cross_tenant_and_cross_alias_duplicates` 等 11 项覆盖状态原子/游标/RRF/地址规则/冲突；`transfer_missing_size_is_recomputed_and_resume_rechecks_quota` 覆盖缺失大小重算与 resume 配额锁内复检 |
| 回环 TCP、匿名 `session.open` 禁止与委托会话 | Core `phase6_2a::tcp_listeners_authentication_limits_concurrency_and_shutdown`、`tcp_connection_limit_idle_timeout_and_draining_shutdown`、`non_loopback_bind_requires_explicit_env_opt_in` 验证环回 TCP 鉴权/请求限额/并发上限/空闲与写超时/停止排空、TCP data 拒绝匿名 `session.open`、admin 签发委托会话可用、非环回未设 `SHIORI_ALLOW_REMOTE_BIND=1` 拒绝而设置后启动成功；CLI `core_restart_preserves_tcp_listeners_and_remote_bind_opt_in` 验证 `core restart` 保留实际监听地址并在 CLI 进程未携带环境变量时为非环回监听向后继 Core 传递开关；`library_add_rejects_mismatched_data_channel_instance` 验证 data 会话实例与 admin 不一致时拒绝注册 |
| failover 写权释放证明、单租户恢复与基线隔离 | CLI `phase6_2::single_tenant_restore_and_host_failover_keep_other_tenant_running` 验证单租户备份恢复后新 Core 接管、其他租户读写/查询持续可用、恢复审计与事件序号连续；`failover_accepts_an_offline_old_library` 覆盖离线旧库明确关闭场景；`failover_requires_verified_write_ownership_release` 覆盖超时/不可达/锁未释放/旧 Core 在线但库目录不可见拒绝 `write_ownership_unverified`、旧核心仍在线 `old_core_still_online` 与成功更新（0.3.0 复验补充在线+不可见目录回归）；`token_file_relative_path_is_absolutized_and_fields_match_contract` 验证令牌文件绝对化、字段一致且状态/输出不含令牌；`concurrent_tenant_add_has_one_winner_and_rebind_blocks_hub_operations` 覆盖并发绑定与改绑阻断 |
| 检索服务管理、快照、幂等、审计与恢复 | Core `phase6_2b::search_service_admin_config_sync_idempotency_audit_and_backup_restore` 验证默认关闭/endpoint 校验/环回与非环回开关/幂等冲突/审计与事件/数据会话拒绝/schema v2 快照/权限 0700·0600/备份恢复保留配置且清空派生快照后重建；CLI `phase6_2::search_service_cli_config_sync_audit_and_restore_rebuild` 以真实 CLI 验证 `get` 默认关闭、`set` 回环开关与非法/非环回拒绝（无 env）及 Core 进程显式 env 接受（重启后 `sync` 再次拒绝 `non_loopback_endpoint`）、幂等重放/冲突、审计与 `search_service.changed` 事件、`sync` 输出 generation/document_count/hash 与幂等、独立 CLI `backup create/restore` 恢复后由 `search-service sync` 重建快照、关闭服务后检索结果与开启前一致且响应不含 `search_service` 字段 |
| 检索一致性、字段掩码、作用域与降级复核 | Core `phase6_2b::search_service_matches_in_process_and_tracks_scope_and_versions`、`search_service_parity_aliases_phrases_filenames_and_field_acl`、`search_service_large_result_truncation_falls_back_with_parity` 验证启用/关闭结果集合与进程内词法一致、别名/短语/字面文件名/字段级 ACL 一致、访问范围与版本变化即时生效、超过 limit 截断时回退且结果不丢失；`search_service_rechecks_non_loopback_endpoint_at_use_and_after_restore` 验证开关关闭与恢复库后查询降级 `endpoint_not_allowed` 且同步拒绝；CLI 测试验证服务关闭后查询行为不变 |
| 恶意假服务、自动同步/损坏/并发与独立二进制协议 | Core `phase6_2b::search_service_review_drops_out_of_scope_and_rejects_invalid_responses` 使用恶意假服务返回隐藏/范围外/旧版本/错库/错代次/坏 JSON/超大/超时/慢滴字节/计数不一致等响应，确认越权项被本地复核丢弃且整次查询回退或按契约拒绝；`search_service_auto_sync_corrupt_snapshot_rebuild_and_concurrency` 验证自动快照同步、损坏快照重建与并发查询；`shiori_search_binary_is_isolated_deterministic_and_bounded` 直接启动独立二进制验证只读快照/不访问数据库与 Blob/非环回拒绝/ready-file 单行/请求限额/并发与总时限/超时槽位回收/优雅关闭；`search_service` 单元 11 项覆盖快照字段/评分/协议/缓存/上限 |
| 打包、Arch 与冒烟 | `packaging/arch/PKGBUILD` 安装 `shiori-search`，`.github/workflows/ci.yml` 断言 `/usr/bin/shiori-search` 存在并运行 Arch 冒烟；`scripts/package-release.mjs` 在归档构建与校验中要求 `shiori-search`，`scripts/release-smoke.mjs` 检查其存在/版本与 `--help` 必需参数并计入 `search_binary`；本地以 `target/debug` 工件运行 `node scripts/package-release.mjs --target linux-x64 --bin-dir target/debug --out-dir .scratch/phase6_2/release --commit testcommit ... --json` 与 `--verify .scratch/phase6_2/release --extract-dir ... --json` 通过（归档含 `shiori-search`、`SHA256SUMS` 12 文件校验通过），`node scripts/release-smoke.mjs --bin-dir target/debug --platform linux --timeout-seconds 120 --output .scratch/phase6_2/smoke-linux-debug.json` 通过（`search_binary.version=0.2.0`、`help_ok=true`，stdio/HTTP 首搜通过）；未重建 release profile 工件、未执行 Arch/Windows/CI 实跑 |
| CLI 帮助、输出与错误 | `crates/shiori-cli/tests/phase6_2.rs::cli_help_and_usage_errors_stay_consistent` 校验 `core start/restart/upgrade --help` 列出 `--data-listen`/`--admin-listen`/`SHIORI_ALLOW_REMOTE_BIND=1` 与监听保留说明，`search-service set --help` 列出 `--enabled <true|false>`/`--endpoint`/`--idempotency-key`/`SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1`，`hub tenant --help` 与 `hub library failover --help` 参数齐全，缺少必填参数/未知子命令退出码 2；既有帮助/JSON/错误码测试保持通过；`search-service` 输出稳定键值/JSON，错误不含资产内容或库路径 |
| 桌面与 MCP 适配 | `apps/desktop/src/core/methods.ts` 与 `src-tauri/src/lib.rs` ALLOWED_METHODS 顺序一致并新增 `admin.tenant.ensure` 与 `admin.search_service.get/set/sync`，`api.ts` 薄包装返回 `SearchServiceStatus`/`SetResult`/`SyncResult`，`status` 页“独立只读检索服务”卡片只读展示启用/端点/快照有效/同步/文档数/代次/时间/哈希及 JSON（无配置/同步按钮）；新增 `searchService.ts` 与 2 项辅助测试，前端 145 项与 `vue-tsc`/Vite 构建通过；MCP 工具面 21 个与档位 13/15/21 保持不变，`shiori-mcp` 64 项测试（含 stdio/HTTP 21 工具矩阵）通过 |

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 6.2A Core | `crates/shiori-core/tests/phase6_2a.rs`（5 项） | 租户 get/set 校验/幂等/审计/事件/备份恢复；ensure 原子绑定与 `tenant_mismatch`；环回 TCP 鉴权/限额/并发/排空关闭与匿名 `session.open` 禁止；连接上限/空闲超时/写超时；非环回绑定显式环境开关 |
| 阶段 6.2B Core | `crates/shiori-core/tests/phase6_2b.rs`（8 项）与 `search_service` 单元（11 项） | 管理配置/同步/幂等/审计/备份恢复；真实 `shiori-search` 一致性与作用域/版本变化；恶意假服务越权/隐藏/旧版本/错库/错代次/坏 JSON/超大/超时/慢滴字节/计数不一致/离线/stale 重试；自动同步/损坏快照/重建/并发；独立二进制协议限额/非环回拒绝/隔离/超时槽位回收/优雅关闭；别名/短语/字面文件名/字段级 ACL 一致；大结果截断回退一致；非环回开关关闭与恢复库后拒绝降级 |
| 阶段 6.2 Hub 单元 | `cargo test -p shiori-hub --locked`（11 项） | 状态原子保存/恢复/旧字段兼容/审计上限（5）；游标签名与 RRF（2）；跨租户全局注册冲突（1）；地址规则/连接结果分类/拒绝连接（3） |
| 阶段 6.2 CLI | `crates/shiori-cli/tests/phase6_2.rs`（12 项） | 真实多 Core + TCP + 临时 Hub：租户隔离/配额/令牌不泄露/跨租户重复运行时拒绝/并发绑定与改绑阻断；单租户恢复与 host failover、离线旧库、写权释放证明、令牌文件绝对化、data 实例不匹配、缺失大小重算与 resume 配额；`core restart` 保留 TCP 监听与非环回开关；`search-service get/set/sync` 校验/幂等/审计/恢复重建/关闭行为不变；CLI 帮助与用法错误 |
| 桌面 Rust | `cargo test -p shiori-desktop --locked`（48 项） | 既有 Core 生命周期/上传/MCP HTTP/白名单测试（桌面白名单与前端 `methods.test.ts` 一致） |
| 前端 | `pnpm --dir apps/desktop test`（145 项）与 `pnpm --dir apps/desktop build` | 新增搜索服务状态/端点/快照摘要 2 项与 6.2 白名单用例；既有白名单/流程/组件逻辑；`vue-tsc --noEmit` 与 Vite 构建 |
| MCP 回归 | `cargo test -p shiori-mcp --locked`（64 项） | 21 工具与档位 13/15/21 不变、stdio/HTTP 一致、新增 admin 方法/事件不改变工具 schema/错误语义 |
| 发布脚本本地校验 | `node --check scripts/package-release.mjs scripts/release-smoke.mjs`、debug 工件打包/校验/解包与冒烟 | 归档与校验要求 `shiori-search`、版本/帮助检查、stdio/HTTP 首搜通过；不替代 release profile/Arch/Windows/CI 实跑 |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查全部通过；应用版本 0.2.0；Core API v0.43、MCP v0.34、设计书 v0.34、实现计划 v0.32、本记录 v0.24；库 schema v22；MCP 工具 21 个（13/15/21） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：588 项，0 失败（`shiori-api` 30；`shiori-core` 381，含 `phase6_2a` 5、`phase6_2b` 8 与 `search_service` 单元 11；`shiori-hub` 11；`shiori-cli` 54，含 `phase6_2` 12；`shiori-desktop` 48；`shiori-mcp` 64）；doc-tests 0 |
| 阶段 6.2 专项 | `cargo test -p shiori-cli --test phase6_2 --locked`；`cargo test -p shiori-core --test phase6_2a --locked`；`cargo test -p shiori-core --test phase6_2b --locked`；`cargo test -p shiori-hub --locked` | 全部通过（CLI 12 项、Core 5+8 项、Hub 11 项；真实 Core/TCP/Hub/`shiori-search` 子进程） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 145 项通过（新增 2 项搜索服务辅助测试与 6.2 白名单用例），0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 48 项通过 |
| 发布脚本一致性 | `node scripts/package-release.mjs --target linux-x64 --bin-dir target/debug ...`、`--verify ... --extract-dir ...`、`node scripts/release-smoke.mjs --bin-dir target/debug --platform linux --timeout-seconds 120 ...` | 本地 debug 工件通过；归档包含 `shiori-search` 且 `SHA256SUMS` 校验通过；冒烟 `search_binary.version=0.2.0`、`help_ok=true`，stdio/HTTP 首搜通过（非 release profile/Arch/Windows/CI 实跑） |

### 复现命令、限制与未验证项

- 本地复现命令：`cargo test -p shiori-core --test phase6_2a --locked`、`cargo test -p shiori-core --test phase6_2b --locked`、`cargo test -p shiori-hub --locked`、`cargo test -p shiori-cli --test phase6_2 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`、`cargo test -p shiori-desktop --locked`。CLI 典型流程：`shiori --runtime-dir <RUNTIME> core start --library <LIB> --data-listen 127.0.0.1:0 --admin-listen 127.0.0.1:0 --json` → `shiori --runtime-dir <RUNTIME> search-service get --json` → `shiori --runtime-dir <RUNTIME> search-service set --enabled true --endpoint 127.0.0.1:41888 --idempotency-key <KEY> --json` → `shiori --runtime-dir <RUNTIME> search-service sync --idempotency-key <KEY> --json` → `shiori-search --snapshot <LIBRARY>/derived/search_service/snapshot.json --listen 127.0.0.1:41888 --ready-file <PRIVATE>/search.ready --shutdown-on-stdin-eof` → `shiori search <QUERY> --json`；多租户/Hub 流程见[阶段 6.1 实测验收记录](#阶段-61-实测验收记录2026-12-24)与 README 的 `hub tenant`/`failover` 示例。
- **条件/未验证项（如实标注）**：真实 TLS 终止代理、SSH 隧道/反向代理、跨主机网络、远程 UI/MCP 经代理访问与多主机 DNS/防火墙配置未执行（本地只验证环回 TCP、非环回绑定开关与 `library failover` 的写权释放/新实例校验）；Windows 原生构建/运行、Arch 实机安装、GitHub Actions 实跑与真实外部模型仍未验证；本轮未重建 release profile 发布工件/桌面发布二进制，打包器与 release-smoke 仅以本地 debug 工件验证脚本一致性；`shiori-search` 独立二进制端到端由 Core `phase6_2b` 测试覆盖，CLI 测试不单独启动该二进制且未以“跳过”冒充通过。
- **桌面/CLI 范围（如实标注）**：桌面对搜索服务仅新增只读状态卡片，不提供启用/endpoint 配置或同步按钮，也未新增租户/远程/主机接管 UI（相关操作仍用 CLI/Hub 命令）；CLI 的 `search-service` 面向本机当前运行时 Core，`--tenant`/Hub 路径通过 `hub` 子命令管理。MCP 仍为单库绑定，远程访问需经本地运行时或受保护隧道，不提供未认证远程入口。
- **后续能力**：阶段 6.3 实时协作与阶段 7 联合验收已实现（分别见[阶段 6.3 实测验收记录](#阶段-63-实测验收记录2026-12-24)与[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)）；当前 `shiori-search` 只提供词法候选（向量/融合/预览仍由 Core 完成），超过服务响应/结果上限时按设计降级进程内词法路径，未做大规模快照/高并发性能基准。

## 阶段 6.3 实测验收记录（2026-12-24）

2026-12-24 在本地 Linux 完成阶段 6.3 实时协作与冲突处理的适配与验收（应用版本仍为 0.2.0；Core API v0.44、MCP v0.35、设计书 v0.35、实现与交付计划 v0.33；库 schema v23；MCP 工具 21 个与档位 13/15/21 保持不变）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0。测试使用真实临时库、真实 `shiori-core` 进程、真实 CLI 子进程、真实数据会话与 ACL/字段策略，不使用 mock 存储或权限。

### 范围

- **事件长轮询与流代次（§17.1）**：`events.watch`（data/admin 只读）支持 `after_seq`（独占游标，默认 0）、`limit` 1–500（默认 100）、`timeout_ms` 0–30000（默认 5000，0 立即返回），结果含 `events`/`next_seq`/`latest_seq`/`oldest_available_seq`/`has_more`/`gap`/`stream_epoch`/`timed_out`；有可见事件立即返回，否则单请求单响应等待至事件、超时、关闭、会话撤销/过期或访问代次变化，等待期间不持锁、不推送帧；扫描越过隐藏事件推进 `next_seq` 且不产生幽灵页；事件日志裁剪后 `gap = true` 从 `oldest_available_seq` 返回。协作关键事件在 `data.actor` 携带 `principal_kind`/`principal_id`/`session_id`/`adapter`（不含令牌），元数据事件保留 `changed_fields`/`metadata_revision`/`previous_revision`/合并决定；`access.*` 对 data 不可见，隐藏资产/字段与决定列表按可读性过滤；`events.read` 兼容携带 `stream_epoch`。
- **元数据三方合并（§17.2）**：`assets.merge_metadata`（data 需 `metadata_write`，admin 绕过字段策略；支持幂等键与 `dry_run`）；`expected_revision` 必须等于当前修订（否则 `stale_revision` 附可读当前元数据），`base_revision` 必须为 1–当前修订（`invalid_base_revision`）并从历史重建基线；`patch` 沿用 `update_metadata` 语义，local 与 current 逐描述字段比较（不含 `collections`），冲突由 `choices[{field, decision: local|current|manual, value?}]` 解决（`missing_value`/`duplicate_choice`/`field_not_conflicting`/`unknown_field` 与人工值类型/长度/关系校验）；未解决返回 `needs_resolution` 且不写权威/审计/事件/决定/幂等；全部解决后与 current 相同返回 `no_changes`/`would_no_changes`，否则按既有元数据提交路径生成新修订（字段策略、人工值保护、关系目标、来源/复核、历史、审计 `assets.merge_metadata`、outbox、分析钩子、事件 `asset.metadata_merged`、索引代次）并同事务写入 `conflict_decisions`（`kind = "metadata"`、`base_ref`/`expected_ref`/`result_ref`、`choices_json` 每字段 `base`/`local`/`current`/`final`/`decision`、`actor_json`、`detail_json`）；响应按 ACL 过滤，隐藏资产 `not_found`，不可读字段 `field_out_of_scope`，幂等重放按当前访问裁剪或 `not_found`。
- **播放语义合并（§17.3）**：`assets.merge_frame_structure`（data 需 `full_content_write`，admin 绕过；支持幂等键与 `dry_run`）；`base_version_id` 必须属于该资产（`invalid_base_version`），`expected_version_id` 必须等于当前版本（`stale_version` 附当前版本号/结构摘要/基线），回收站 `conflict`/`asset_not_active`、隐藏资产 `not_found`；`frame_structure` 复用 `set_frame_structure` 规范化与校验（网格/explicit/files/空帧/序列/计时/边界/文件引用），按当前 FileRef 归一化并计算差异；`dry_run` 返回 `would_merge`/`would_no_changes` 与 `summary`/`diff` 不建版本；正式提交创建 `origin = structure_update` 的不可变新版本（版本号递增、复用 FileRef/Blob、旧版本/历史保留、默认序列/预览/索引/搜索失效与重建语义不变），写审计 `assets.merge_frame_structure`、事件 `asset.version_created`/`asset.frame_structure_merged` 并递增索引代次，同事务写入 `conflict_decisions`（`kind = "frame_structure"`、`base_ref = base_version_id`、`expected_ref = expected_version_id`、`result_ref = 新 version_id`、`choices_json = {summary, diff, choices}`、`actor_json`、`detail_json`）；`choices` 仅作决定记录（默认 `manual`）原样归一化回显，不参与结构计算；无差异 `no_changes` 不建版本/决定，幂等重放返回原结果。
- **决定查询、备份恢复与事件流代次（§17.4）**：`admin.conflict_decisions.list`（仅 admin 只读）按 `asset_id?`/`kind?`/`limit?`（1–200 默认 50）/`cursor?`（上页最后 `decision_id`，未知 `invalid_request`/`invalid_cursor`）以 `(created_at DESC, decision_id DESC)` 返回 `ConflictDecisionView` 与 `next_cursor`；schema v23 新增 `conflict_decisions` 表与 `settings.event_stream_epoch`（默认 0）；备份校验/恢复要求决定表与列存在、校验必填字段/枚举/RFC3339/JSON 结构，恢复保留决定/事件/审计并递增 `event_stream_epoch`、写 `library.restored`；客户端 epoch 变化即重读视图。
- **CLI/桌面/MCP 适配**：CLI 新增 `events watch --after-seq N [--limit N] [--timeout-ms N] [--follow] [--json]`（映射 `events.watch`，JSON 输出完整结果，文本稳定输出 `event_type`/`next_seq`/`latest_seq`/`oldest_available_seq`/`stream_epoch`/`has_more`/`gap`/`timed_out`）、`asset merge-metadata --asset-id ID --base-revision N --expected-revision N --patch <JSON_OR_FILE> [--choices <JSON_OR_FILE>] [--dry-run] [--idempotency-key KEY] [--json]`（`choices` 内联数组/文件；`needs_resolution` 退出码明确为 0 并在帮助与输出中说明，脚本检查 `.status`；`dry_run` 不写；`stale_revision`/非法基线/非法选择/无效 JSON 非零退出且错误不打印当前元数据正文）、`asset merge-frame-structure --asset-id ID --base-version-id VID --expected-version-id VID --frame-structure <JSON_OR_FILE> [--choices <JSON_OR_FILE>] [--dry-run] [--idempotency-key KEY] [--json]`（输出 status/version_id/version_number/summary/diff/decisions；`stale_version`/`invalid_base_version` 非零）与 `conflict-decisions list [--asset-id] [--kind metadata|frame_structure] [--limit] [--cursor] [--json]`；桌面 `apps/desktop/src/core/methods.ts` 与 `src-tauri/src/lib.rs` ALLOWED_METHODS 顺序一致加入 `events.watch`/`assets.merge_metadata`/`assets.merge_frame_structure`/`admin.conflict_decisions.list`，`api.ts` 薄包装与类型齐全；`stores/events.ts` 改用 `events.watch` 长轮询（失败退避重试同一游标，重复事件按 seq 去重，`gap`/`stream_epoch` 变化或重连尾部回退时重置游标并失效全部视图域）；`MetadataEditor.vue` 在 `stale_revision` 时提供三方合并面板（展示 base/local/current，支持 local/current/manual JSON 选择、`dry_run` 预演、正式提交、幂等键与冲突变化后需重新预演），保持未提交草稿与外部重读分离；帧结构合并 UI 未新增（桌面现有资产编辑无帧结构/播放语义入口），由 CLI/API 与白名单薄包装提供；MCP 工具面保持 21 个与 13/15/21，不新增工具（AI 继续用 `update_metadata`/`set_frame_structure` 接收 `stale_revision`/`stale_version`）。

### 实测证据

| 项目 | 实测结果与证据 |
|---|---|
| 事件立即返回、等待、超时、唤醒与 actor/差异 | Core `phase6_3::events_watch_long_poll_actor_and_visibility` 验证有事件立即页、`timeout_ms = 0` 空页 `timed_out`、等待 120ms 超时、另一连接写元数据后约 150ms 内唤醒并携带 `changed_fields`/`metadata_revision`/`previous_revision` 与 `actor{principal_kind, principal_id, session_id, adapter}`、limit 1 分页无重复、隐藏事件推进游标、关闭/撤销/访问代次返回语义；CLI `phase6_3::events_watch_returns_times_out_and_wakes_on_other_session_writes` 以真实 CLI 子进程验证 `--after-seq/--limit/--timeout-ms`、立即返回/0 超时/150ms 超时/另一 AI 会话更新唤醒（`actor` 含 `session_id`/`adapter`、`changed_fields`、`stream_epoch`）、游标重连不重放、文本输出字段与非法参数非零退出 |
| 元数据三方合并、choices、manual、dry_run 与幂等 | Core `phase6_3::metadata_merge_conflicts_choices_history_policy_and_acl` 验证未解决冲突完整差异且无权威/审计/事件/决定写入、`local` 合并新修订/字段来源/历史/`asset.metadata_merged`/`conflict_decisions`、幂等重放与不同参数冲突、`current` 选择与非冲突字段保留、`tags` 人工值归一化、`dry_run` 不写、`stale_revision`/`invalid_base_revision`、缺失人工值/类型/非冲突/未知/重复选择、字段策略（AI 受限、admin 绕过、人类允许）、人工值保护、隐藏资产 `not_found`/隐藏字段 `field_out_of_scope`/响应过滤/隐藏后幂等重放 `not_found`；CLI `phase6_3::merge_metadata_conflicts_choices_dry_run_idempotency_and_acl` 以真实 CLI 验证内联 patch、`needs_resolution` 退出码 0 与文本/JSON 输出、choices 文件、`dry_run`、正式合并（修订 3）、幂等重放、stale/invalid base/非冲突选择/无效 JSON/数组 patch 错误不泄露元数据正文、`current`/`manual` 决定、CLI 决定列表输出与数据会话 ACL（隐藏资产不泄露、隐藏字段与过滤响应） |
| 播放语义合并、版本与冲突 | Core `phase6_3::frame_structure_merge_versions_diff_audit_and_acl` 验证基于 v1 的 `dry_run`/正式合并创建 v3（差异/摘要/决定记录/审计/事件 `asset.version_created`/`asset.frame_structure_merged`）、幂等重放与冲突、`stale_version` 附当前版本号/摘要/基线、历史 v1/v2/v3 可读且当前/搜索仅当前版本、无变化 `no_changes`、无效基线与 ACL；CLI `phase6_3::merge_frame_structure_dry_run_versions_stale_and_decisions` 以真实 CLI 验证 `dry_run`（无新版本）、choices 文件/内联回显、正式合并 v1→v2、幂等重放、`stale_version`、重读 v2 后以历史基线 v1 合并出 v3、文本 `would_no_changes`、`no_changes` 不建版本/决定、`invalid_base_version`、历史版本读取与决定记录（v2/v3 两次，`choices` 回显） |
| 决定记录查询、分页与过滤 | Core `phase6_3::schema_v22_to_v23_migration_backup_and_conflict_decision_validation` 验证 v22→v23 迁移保留数据、备份 v23 决定表/列/行校验、恢复保留决定且 `event_stream_epoch` 递增；CLI `phase6_3::conflict_decisions_list_paginates_and_filters` 以真实 Core 验证两次元数据合并加一次帧结构合并后全局 `limit 2` 两页无重复（共 3 条）、按 `asset_id`/`kind` 过滤、未知游标 `invalid_cursor` 非零、非法 kind 退出码 2；CLI JSON/文本输出包含 `decision_id`/`kind`/`base_ref`/`expected_ref`/`result_ref`/`choices`/`actor`/`detail`/`has_more`/`next_cursor` |
| 双人类 + 双 AI 会话端到端、断线重连、权限/版本/审批/交付/恢复 | Core `phase6_3::collaboration_end_to_end_cursor_actor_approval_export_restore_epoch` 以两个人类会话与两个 AI 会话完成协作事件游标/actor、冲突合并、权限变化后的可见性、版本/修订、审批请求与决定、导出交付、备份恢复到新库后 `event_stream_epoch` 变化与客户端重读视图、旧会话撤销与幂等清理；CLI `phase6_2`/`approval`/`delivery`/`ops` 回归保持通过 |
| 桌面事件流、冲突合并与白名单 | 前端 157 项通过：`eventCursor.test.ts` 新增 5 项（首次 epoch 采纳、epoch 变化即使序号延续也失效视图、重连重复 seq 去重、较低尾部重连重置游标与 epoch、缺口页去重推进），`stores/events.test.ts` 用受控长轮询响应驱动真实 store 验证去重/epoch 重置/重连回退/空闲页与 `events.watch` 参数，`metadataMerge.test.ts` 5 项验证冲突默认选择、local/current/manual 选择构造、JSON 人工值解析错误与展示文本，`methods.test.ts` 新增 6.3 白名单用例；`MetadataEditor.vue` 冲突合并面板接入 `assets.merge_metadata` 并通过 `vue-tsc --noEmit`/Vite 构建；桌面 Rust 白名单与 lib.rs 一致测试通过；帧结构合并 UI 未实现（如实标注，仅 CLI/API 与白名单薄包装） |
| MCP 与 CLI 帮助/错误 | MCP 工具面保持 21 个与档位 13/15/21，`docs/contracts/mcp.md` v0.35 文头引用 Core API v0.44 与设计书 v0.35，`node scripts/check-versions.mjs --json` 全部通过；MCP 回归（stdio/HTTP 工具矩阵）通过；CLI `phase6_3::cli_help_and_usage_errors_stay_consistent` 校验 `events watch`/`asset merge-metadata`/`asset merge-frame-structure`/`conflict-decisions list --help` 参数齐全、`needs_resolution` 说明、缺失必填/未知参数/非法类型退出码 2、非法 kind 退出码 2 |

### 关键测试证据

| 项目 | 证据 | 覆盖 |
|---|---|---|
| 阶段 6.3 Core | `crates/shiori-core/tests/phase6_3.rs`（9 项，含复审补充 4 项；阶段签收时为 5 项，当前仓库 9 项） | schema v22→v23 迁移/备份校验/恢复代次与决定保留；事件长轮询立即/超时/唤醒/隐藏/关闭/撤销/访问代次/actor/差异；元数据三方合并/冲突/选择/人工值/策略/人工值保护/幂等/dry_run/ACL；帧结构合并/版本/差异/审计/事件/幂等/stale/历史/ACL；双人类+双 AI 端到端协作/审批/交付/恢复 epoch |
| 阶段 6.3 CLI | `crates/shiori-cli/tests/phase6_3.rs`（5 项） | 真实 CLI 子进程与真实 Core：`events watch` 立即/等待/超时/唤醒/游标/文本/参数校验；`asset merge-metadata` 冲突/choices 文件/current/manual/dry_run/幂等/stale/ACL/输出与错误不泄露；`asset merge-frame-structure` dry_run/正式/幂等/stale/历史基线/新版本/no_changes/决定记录；`conflict-decisions list` 分页/过滤/非法游标与 kind；帮助与用法错误 |
| 桌面 Rust | `cargo test -p shiori-desktop --locked`（48 项） | 既有 Core 生命周期/上传/MCP HTTP 与白名单（与前端 `methods.test.ts` 一致） |
| 前端 | `pnpm --dir apps/desktop test`（157 项）与 `pnpm --dir apps/desktop build` | 新增 `eventCursor` 5 项、`metadataMerge` 5 项、`events` store 1 项与 6.3 白名单用例；`vue-tsc --noEmit` 与 Vite 构建通过 |
| MCP 回归 | `cargo test -p shiori-mcp --locked`（64 项） | 21 工具与档位 13/15/21 不变、stdio/HTTP 一致、新增 admin 方法/事件不改变工具 schema/错误语义 |
| 版本/schema/工具面对齐 | `node scripts/check-versions.mjs --json` | `ok: true`（38 项检查）；应用版本 0.2.0；Core API v0.44、MCP v0.35、设计书 v0.35、实现计划 v0.33、本记录 v0.25；库 schema v23；MCP 工具 21 个（13/15/21） |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查全部通过；应用版本 0.2.0；Core API v0.44、MCP v0.35、设计书 v0.35、实现计划 v0.33、本记录 v0.25；库 schema v23；MCP 工具 21 个（13/15/21） |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：599 项，0 失败（`shiori-api` 31；`shiori-core` 386，含 `phase6_3` 5；`shiori-cli` 59，含 `phase6_3` 5；`shiori-desktop` 48；`shiori-hub` 11；`shiori-mcp` 64） |
| 阶段 6.3 专项 | `cargo test -p shiori-core --test phase6_3 --locked`；`cargo test -p shiori-cli --test phase6_3 --locked` | 全部通过（Core 5 项、CLI 5 项；真实 Core/CLI 子进程/数据会话/ACL） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 157 项通过，0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 48 项通过 |
| MCP 回归 | `cargo test -p shiori-mcp --locked` | 64 项通过（21/13/15/21 工具面不变） |

### 复现命令、限制与未验证项

- 本地复现命令：`cargo test -p shiori-core --test phase6_3 --locked`、`cargo test -p shiori-cli --test phase6_3 --locked`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`、`cargo test -p shiori-desktop --locked`。CLI 典型流程：`shiori --runtime-dir <RUNTIME> events watch --after-seq 0 --timeout-ms 0 --json` → `shiori --runtime-dir <RUNTIME> asset merge-metadata --asset-id <ID> --base-revision 1 --expected-revision 2 --patch '{"title":"..."}' --json`（未解决冲突退出码 0 且 `status = "needs_resolution"`）→ 加 `--choices '[{"field":"title","decision":"local"}]' --dry-run` 预演 → 去掉 `--dry-run` 正式合并（`--idempotency-key`）→ `shiori --runtime-dir <RUNTIME> asset merge-frame-structure --asset-id <ID> --base-version-id <V1> --expected-version-id <V2> --frame-structure <JSON_OR_FILE> --json` → `shiori --runtime-dir <RUNTIME> conflict-decisions list --asset-id <ID> --json`。
- **桌面范围（如实标注）**：事件流已由 `events.read` 轮询改为 `events.watch` 长轮询并处理 epoch/gap/重连去重；元数据编辑器在 `stale_revision` 时提供三方合并面板并接入 `assets.merge_metadata`；**帧结构/播放语义合并没有桌面 UI**（现有桌面资产编辑无帧结构编辑入口），仅提供桌面白名单/薄包装与 CLI/API；未在真实图形桌面中用两个窗口手工点击走查合并面板、未执行“双人类+双 AI”多进程桌面 UI 手工走查（端到端由 Core 集成测试与 CLI 验证），前端冲突面板由辅助单元测试与 `vue-tsc`/构建覆盖而非浏览器端到端测试。
- **未验证项**：Windows 原生构建/运行、Arch 实机安装、GitHub Actions 实跑、发布版桌面二进制与真实外部模型仍未验证；未重建 release profile 发布工件；阶段 7 联合验收见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)；未做大量协作客户端/高并发事件长轮询压力基准。
- **后续能力**：阶段 7 联合验收已实现，见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)；真实多进程桌面 UI 手工走查、Windows/Arch/CI、真实外部模型与完整版 release 工件仍待验证。

## 阶段 7 联合验收记录（2026-12-24）

2026-12-24 在本地 Linux 完成阶段 7 历史库升级与完整版联合验收（应用版本 0.2.0；Core API v0.45、MCP v0.36、设计书 v0.35、实现与交付计划 v0.34、验收记录 v0.26；库 schema v23；MCP 工具 21 个与档位 13/15/21 保持不变）。环境：Linux 7.3.9-1-cachyos x86_64（CachyOS）；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0；`ffmpeg`/`ffprobe` n9.1 可用。测试使用真实临时库、真实 `shiori-core` 进程、真实 `shiori-hub` 协调器、真实数据/管理会话、本地确定性 HTTP 测试 provider 与合成样本，不使用 mock 存储或权限。

### 范围与测试入口

- **测试入口**：`crates/shiori-core/tests/phase7.rs`（5 项测试）与辅助模块 `crates/shiori-core/tests/phase7_support/mod.rs`（真实 `shiori-core` 进程/工作区、`ProviderStub`、合成 AV 片段/字幕/音频突发、Spine/glTF 夹具、媒体索引/权限/事件辅助）。“历史样本库”由调试构建专用 `crates/shiori-core/src/test_support.rs::create_historical_library` 按生产迁移 SQL 生成 MVP schema v4 与 v1 schema v14 库（含真实 Blob、元数据、搜索行、outbox 与旧任务记录；`crates/shiori-core/src/db.rs::apply_migrations_up_to` 仅在 `debug_assertions` 启用，release 构建返回禁用错误/被编译排除），随后由当前 Core 走正常启动备份与迁移路径升级到 v23（迁移前备份成功后，在单一 SQLite 事务中执行全部待执行迁移；任一步失败整体回滚并保留备份，重试再生成新备份）。
- **5 项测试**：
  1. `historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities`
  2. `historical_v1_v14_library_upgrades_and_reruns_old_tasks`
  3. `historical_migration_failure_rolls_back_and_newer_schema_exits_code_4`
  4. `joint_workflow_fresh_environment`
  5. `joint_workflow_upgraded_v14_environment`
- **契约与设计位置**：迁移前备份/单事务/退出码 4 见[Core API §1.3/§8.42](../contracts/core-api.md)；候选集/相似/能力/取消 §8.46–§8.50，模型切换 §8.51–§8.55，权利/访问 §8.56–§8.57，内容/时间/模型 §8.59–§8.64，多库转移 §8.65，租户/主机接管 §8.66–§8.67，读时检索服务 §8.68，冲突合并 §8.69–§8.70；设计见 §4.6、§9–§17；MCP 工具面 21/13/15/21 见 [MCP 契约 §2.2/§3](../contracts/mcp.md)。阶段 7 未新增 MCP 工具或 CLI 命令。

### 历史库升级证据

| 项目 | 实测结果与证据 |
|---|---|
| MVP schema v4 样本库升级 | `historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities`：启动后 `server.info` schema 23、库 ID 不变；`backups/migration-v4-to-v23-*` 恰有 1 份，备份 `catalog.db` 的 `schema_migrations` 为 4、`assets` 有 2 行、无 `asset_rights`，备份 `library.json` 为 schema 4；原库 `library.json` 为 23；新表 `asset_rights`/`asset_rights_history`/`access_rules`/`content_profiles`/`content_units`/`timed_tracks`/`media_frames`/`media_index_state`/`candidate_sets`/`transfer_receipts`/`conflict_decisions`/`asset_classes` 均存在；旧资产各获得 revision 1 权利种子（`updated_by_json` 含 `schema_v17_seed`，共 2 行）；旧资产 A 的 8 帧 FrameMap（第 8 帧为空帧）、12 FPS 序列、主文件 Blob 哈希与系列元数据保持，静态图 D 保持；旧导入任务 `import_commit` 仍为 succeeded；旧资产直接搜索“向上爆发”命中 2、`frame_sequence` 过滤命中 A、`series` facet 计数 2；预览 `f01` 读取 PNG 与 `image_sha256` 一致；`frames` 导出成功并生成 1 条交付记录；升级后复跑 MVP 导入并检索到“MVP 复跑”。 |
| v1 schema v14 样本库升级与旧任务复跑 | `historical_v1_v14_library_upgrades_and_reruns_old_tasks`：`backups/migration-v14-to-v23-*` 恰有 1 份，备份 schema 14 且含 `output_roots`、无 `asset_rights`/`conflict_decisions`，备份 `library.json` 为 schema 14；原库 `library.json` 为 23；旧 `analysis_batch` 任务结果保留（`semantic_analysis`，首项为 A）；旧资产搜索“向上爆发”命中 2、D 预览 `ok`、A 的 `frames` 与 `source_files` 导出均通过清单哈希校验；启用本地确定性 provider stub `v1-semantic`/`v1-model` 后复跑语义分析批次成功且 `semantic_analysis`/`v1-model` 调用恰为 1；随后执行同一 `verify_upgraded_capabilities`。 |
| 升级后新能力（两库共用验证） | `verify_upgraded_capabilities` 在两库均验证：种子权利读取与修订（`license_scope=commercial`、`valid_from`/`valid_until`、`review_status=accepted`、`responsible_party`、`source_credential`、`note`，revision 2/status valid）；访问规则绑定 AI 主体仅允许 A 且字段集裁剪，AI 搜索仅见 A、隐藏 D 返回 `not_found`、`assets.rights.get` 仅 4 字段且请求 `note`/`source_credential` 返回 `out_of_scope`/`field_out_of_scope`；候选集创建/捕获版本预览 `f01`；`find_similar` 无视觉索引返回 `conflict`/`visual_index_missing`，批量视觉向量后管理员可见 D、AI 结果排除 D；`content.inspect` 旧版本 profile `png`/`frame_sequence`/parsed；双人类帧结构更新 24 FPS（v2）与 `stale_version` 后以历史基线 v1 手工合并 30 FPS 生成 v3 + `conflict_decisions`/`asset.frame_structure_merged` 事件；`admin.transfer` 导出/导入/完成回执与源回收站、`transfer_receipts` 状态；备份 v23 校验通过、恢复到新路径后库 ID 保持、会话撤销需重签、派生清空，重启新 Core 复核当前 v3/历史 v1、权利修订 2、访问规则、旧版本预览与恢复审计。 |
| 迁移失败回滚、重试与未来 schema | `historical_migration_failure_rolls_back_and_newer_schema_exits_code_4`：在 v14 样本库注入冲突表 `transfer_receipts(x)` 后启动 Core 失败（非零且非 4，stderr 含 `failed to apply library migration`）；库 `schema_migrations` 仍为 14、冲突表保持 1 列、无 `job_history`、`library.json` 仍为 14、迁移前备份存在 1 份；移除冲突表后再次启动成功迁移至 23、资产可读且生成第 2 份迁移备份；另建 `library.json` schema 24 的“未来库”并以同构建启动，Core 以退出码 `4` 拒绝、stderr 含 `newer than supported`、`library.json` 保持 24、未创建 `backups` 目录。 |

### 联合工作流三步映射

`joint_workflow_fresh_environment` 从空环境 `Workspace::start()` 创建库并导入完整夹具；`joint_workflow_upgraded_v14_environment` 从 v1 schema v14 历史样本库启动（断言 schema 23、库 ID 保持、`migration-v14-to-v23-*` 1 份、旧任务保留并复用样本 A/D），再导入同一批补充夹具。两者执行同一 `run_joint_workflow`，逐项对应[完整版手册 §7](./03-full.md#7-联合验收)：

| handbook 7 步骤 | 联合测试映射与实测结果 |
|---|---|
| 1. 人类授权 AI 在两个库内寻找同系列特效与配套音频；AI 用参考帧缩小范围，保留有序候选，按时间定位声音片段，读取授权权利信息 | **连接与权限**：源库（tenant-a）、目标库（tenant-a）与租户乙独立 Core/库注册到同一 `Hub` 目录；AI 主体 `ai-scout` 对源/目标配置仅允许资产子集与字段集（含 `license_scope`/期限/复核，不含 `note`/`responsible_party`/`source_credential`），隐藏资产 D 从不授权；管理员修订特效与音频权利（commercial/期限/accepted 与 internal/unreviewed 等）并保留私有字段。**权利与 ACL**：AI 读权利仅见可读字段，隐藏字段 `out_of_scope`/`field_out_of_scope`，隐藏 D `not_found`；ACL 收紧前描述搜索可见 `peer`；系列/帧序列/格式过滤结果排除 D；隐藏 facet 字段 `out_of_scope`；跨库 Hub 检索 `coverage.requested=2/online=2/partial=false`，源库与目标库卡片携带 `library_alias`/`library_id`/当前 `version_id`，排除隐藏 D 与租户乙资产；租户甲检索租户乙库返回 `out_of_scope`/`tenant_mismatch`。**参考帧相似**：无索引 `visual_index_missing`；配置外部 stub `provider-a`/`model-a`/v1（视觉/转写/OCR/语义）并提交视觉向量批次（有模型调用）；管理员 `find_similar` 参考 `f01` 可见 `peer` 与 `D`、排除自身；AI 仅见 `peer`、排除 `D` 与自身，`retrieval.modes_used` 含 `visual_vector` 且 `visual_vector_indexed≥1`。**时间媒体**（本机 FFmpeg）：合成 MKV（16×16@25fps 100 帧/4 秒，两段音频突发 0–800ms 440Hz 与 1600–2400ms 660Hz，侧载 SRT “lantern in the mist” 0.5–1.2s 与 “another lantern” 2.5–3.1s）；`media_index` 完成且 `tool_missing=false`，`content.inspect` 轨道含 `Video`+`Audio`、`timed_index.status=done`、`subtitle_cue≥2`；转写批次完成、`transcript_segment≥2`；搜索 “orchid” 得 ≥2 条 `TimedHitBasis::Transcript` 命中（覆盖 `≤100–≥700ms` 与 `≥1550–≤2450ms`）；搜索 “lantern” 得 ≥2 条 `Subtitle` 命中（`500–1200ms` 与 `2500–3100ms`）；`content.audition` 返回 `audio/wav`、轨道/起止与首个转写命中一致、RIFF 头且 `sha256` 匹配；`previews.timed` `[800,1600)@12Hz` filmstrip 帧时间均在区间内。**候选集**：AI 与人类 oper 分别创建不同顺序候选集（AI：`peer f00`、`effect f01`、clip；人类：`effect`、clip、`peer`），AI 预览使用捕获版本 `effect_v1`/`f01`，两会话 `candidates.list` 各见 1 个集合且 ID 不同；随后 AI 与 observer 断开并记录事件游标。 |
| 2. 另一位操作者在远程 UI 确认候选、修改序列并提交；AI 重读当前版本，选定图集和动作素材，移动到目标库，按清单交付；另一个租户并行处理自己的任务 | **人类确认/写回**：operator 预览候选 `effect_v1` 有效并写回 `summary="人工确认：向上爆发序列"`（`BatchStatus::Succeeded`、`applied=true`、元数据修订 2）。**序列修改与合并**：operator `set_frame_structure` 期望 v1 改 24 FPS 生成 v2；reviewer 以 base v1/expected v1 合并 30 FPS 返回 `stale_version`（附当前 v2），随后以 base v1/expected v2/manual `fps=30` 合并成功生成 v3（`MergeStatus::Merged`、version_number 3、summary fps 30、决定记录 `result_ref=v3`）。**断线期间变更与重连**：断线期间收紧 AI 访问规则（移除 `description`），重新连接同一 AI 凭据后读到 `summary`、修订 2、当前 v3（fps 30）、原主 Blob 不变，`description=None`；历史 v1/v2/v3 均可读（origin `import`/`structure_update`/`structure_update`，8 帧含空帧 f7，Blob 一致）；描述搜索对 AI 为空、管理员仍可见；AI 候选集合换版提示 `version_changed`/`current_version_id=v3`/hint，候选预览仍复现捕获 `effect_v1`/`f01` 并附当前 v3。**生命周期**：operator 将 `scratch` 移入回收站（`admin.trash.list` 可见）并恢复为 active。**模型/Spine/glTF 选定**：AI 过滤 `asset_class=model` 得 Spine+glTF；Spine 结合 `model_family=spine`/`model_action=walk`/`model_skin=alt` 唯一命中；glTF `model_family=3d` 唯一命中；模型 facet 计数各 1；`content.inspect` Spine 为 `spine_skeleton`/parsed、模型摘要 family spine、动作 walk、皮肤 alt；`previews.model` 以 `skin=alt`/`animation=walk`/`sample_ms=250` 使用 `shiori-spine-collage` 并回显 skin/animation；glTF 预览 family 3d。**Hub 跨库移动与中断恢复**：`plan source→target` 就绪、源版本/位置 `/models/spine`、步骤 `[export,import,finalize]`，目标无该资产；`commit --stop-after export` 后源回执 `exported` 且带 `exported_at`/`package_digest`，包含 `transfer.json`+`blobs`，源资产仍未删除、目标未见；`resume` 后 `completed` 且 `verified=true`，源资产进入回收站、目标资产 active 且版本/位置/主 Blob 保持，目标 `content.inspect` 解析为 Spine、目标模型预览成功、Hub 检索改由 `target` 返回且 `source` 不再返回该资产。**清单导出与哈希**：源特效 v3 `frames` 导出成功（≥7 输出、清单逐项大小与 SHA-256 校验）；合成视频 `timed_frames [800,1600)@12Hz` 导出成功且清单 `plan.target_count == output_count`、`frames` 长度一致；目标 Spine `source_files` 导出成功且清单 4 个源文件、主文件 `blob_sha256` 一致；历史效v1 `f01` 预览读取哈希匹配。**并行租户**：租户乙线程同时完成自身检索、Hub 检索（仅 `tenant-b-lib`）、候选集创建与 `frames` 导出（2 输出、清单 SHA 64 位），其资产/候选/导出与租户甲集合完全隔离。 |
| 3. 处理中切换模型、重启 Worker、客户端断开后重连；核对候选来源、导出/预览、版本历史、权限、任务进度与审计；最后从备份恢复并重新定位历史帧与媒体片段 | **模型切换/回滚**：切换前记录 `authority_fingerprint`（资产/版本/FileRef）；配置 `provider-b`/`model-b`/v2；切换预演 `visual_embedding` 目标 `model-b`/v2、64 位 `space_id`、eligible 3、pending>0；提交后任务成功且有 `model-b` 调用；激活后 active head 为 provider-b/model-b/v2/generation 1/该 `space_id`，索引状态 head 与 active space 覆盖 `covered_assets≥3`；新 head 下 AI `find_similar` 命中 `peer`、排除隐藏 D，覆盖报告 `visual_space_id` 与 `visual_head_generation=1`，且 `model-b` 调用数不增加（使用索引向量）；回滚 generation 1 后 head 清空并退回策略解析，`find_similar` 再报 `visual_index_missing`；用 `provider-a` 重建后 `find_similar` 恢复且 `visual_head_generation=None`，数据库中 `provider-a` 旧空间向量仍 >0、`provider-b` 新空间向量 >0；切换/回滚前后 `authority_fingerprint` 完全一致。**Core kill/restart 任务恢复与审计**：设置导出处理器延迟后重启 Core，提交两个 `frames` 导出（首个进入 `running`、第二个 `queued`），撤销一个 AI 会话，随后 kill Core 并清除延迟重启；两个任务均成功，首任务 `attempts≥2` 且 `history` 含 `retry`，两份交付清单哈希/目标文件校验通过；重启后审计记录增长且 `seq` 严格递增、事件序号不回退；旧 AI 令牌检索仍可用，被撤销令牌 `session_info` 返回 `unauthenticated`/`session_revoked`。**`events.watch` 断线重连/epoch/审计**：observer 从断线游标经 `events.watch` 分页追平，`stream_epoch=0`、无 `gap`，事件含 `asset.metadata_updated`/`asset.version_created`/`asset.frame_structure_merged`/`asset.trashed`/`asset.restored`/`export.delivered`/`transfer.exported`；管理员事件含 `access.rules_changed`、目标库事件含 `transfer.imported`；稳定游标再读为空页；observer 读取的特效资产、搜索 ID 集合与交付记录数与 Core 管理员权威一致；AI 重放事件同样 epoch 0、游标前进、非空且不含 `access.*`。**备份恢复到新路径/历史帧与媒体重定位**：源库备份 v23 校验通过；恢复到新路径保持库 ID、schema 23、租户甲，`derived_cleared`/`requires_session_reissue`/`sessions_revoked≥1`；启动新 Core 后 `stream_epoch>0`，旧 AI 令牌被拒 `session_revoked`；新会话检索恢复，特效当前 v3/修订 2/人工 summary/原 Blob，Spine 保持 trashed 状态与版本/Blob，首任务恢复 `retry` 历史保留；历史 v1 版本 8 帧（含空帧）与 `previews.get/read` 重建成功；恢复的权利修订 2、访问规则与 ACL 生效（隐藏 D `not_found`、私有字段不可读），恢复审计与 `library.restored` 事件存在；媒体索引重建/重试完成，转写重跑成功，恢复后 “orchid” 仍返回 ≥2 条转写命中，试听 WAV/RIFF 与时间预览正常，`content.inspect` `timed_index=done`/`transcript_segment≥2`；本机 FFmpeg 可用时走完整路径，无 FFmpeg 时该段打印 `SHIORI_TEST_SKIP` 并跳过（见下）。**Hub failover**：`library_failover` 将 `source` 指向恢复库/新运行时，库 ID 保持、租户甲、路径为恢复路径；停止旧源 Core 后 `probe` 显示在线且 `matches_registration=true`；Hub 以 AI 主体再检索 `coverage.online=2`、特效结果来自 `source`、隐藏 D 不出现。**租户乙结果核对**：并行线程返回租户乙库/资产/版本/候选/导出，Hub 结果仅 `tenant-b-lib`，不含租户甲 ID；`hub tenant list`（全量）含甲乙，租户乙视角仅见自身。 |

### 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查全部通过；应用版本 0.2.0；Core API v0.45、MCP v0.36、设计书 v0.35、实现计划 v0.34、本记录 v0.26；库 schema v23；MCP 工具 21 个（13/15/21）；含 `shiori-hub` workspace 成员与 Tauri 对齐 |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：608 项，0 失败（`shiori-api` 31；`shiori-core` 395，含 `phase7` 5、`phase6_3` 9；`shiori-hub` 11；`shiori-cli` 59；`shiori-desktop` 48；`shiori-mcp` 64）；0 ignored |
| 阶段 7 专项 | `cargo test -p shiori-core --test phase7 --locked` | 5 项通过（历史 v4/v14 升级、失败回滚/未来 schema、空环境与升级环境联合流程）；本机 FFmpeg n9.1 可用，时间媒体路径完整执行 |
| FFmpeg 缺失跳过路径 | `PATH=/nonexistent "$(find target/debug -name 'phase7-*' -type f | head -1)" --nocapture`（先由 `cargo test -p shiori-core --test phase7 --locked --no-run` 编译，再直接运行测试二进制以避免 cargo/rustc 依赖 PATH） | 5 项仍通过；输出 2×`SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context=phase7 joint workflow timed audio` 与 2×`... context=phase7 timed media re-location after restore`；不设 `SHIORI_REQUIRE_FFMPEG_TESTS=1` 时条件跳过，设置为 `1` 且缺工具时失败（`phase7_support::require_ffmpeg_or_skip`） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 157 项通过，0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust 测试 | `cargo test -p shiori-desktop --locked`（含于 workspace） | 48 项通过 |
| MCP 回归 | `cargo test -p shiori-mcp --locked` | 64 项通过（21/13/15/21 工具面与双传输不变） |

### 复现命令与测试计数说明

- 复现命令：`cargo test -p shiori-core --test phase7 --locked -- --nocapture`、`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-versions.mjs --json`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`、`cargo test -p shiori-desktop --locked`、`cargo test -p shiori-mcp --locked`。阶段 6.1/6.2/6.3 记录中的测试数为其签收时快照；阶段 7 复跑时仓库实际计数为上述 608 项（`phase6_1` Core 9/CLI 10，`phase6_2a` 5/`phase6_2b` 8/搜索服务单元 11/CLI `phase6_2` 12，`phase6_3` Core 9/CLI 5；Hub 单元总计 11）。
- FFmpeg 条件跳过：`run_joint_workflow` 开头调用 `require_ffmpeg_or_skip`，不可用时仅在 `clip` 为 `None` 时跳过时间媒体导入/索引/转写/试听/预览/恢复重定位块并打印稳定 `SHIORI_TEST_SKIP` 上下文，其余历史升级、候选、模型、跨库移动、导出、重启、事件、备份恢复与 failover 仍执行；本机 FFmpeg/ffprobe n9.1 可用，已走完整路径，并另以空 `PATH` 手动验证跳过路径。

### 关联阶段与格式族独立验收记录

| 内容 | 记录与证据 |
|---|---|
| 各阶段记录 | [阶段 1.3](#阶段-13-实测验收记录)、[阶段 2](#阶段-2-实测验收记录)、[阶段 3.1](#阶段-31-实测验收记录)、[阶段 3.2](#阶段-32-实测验收记录)、[阶段 3.3](#阶段-33-实测验收记录)、[阶段 4.1](#阶段-41-实测验收记录2026-12-23)、[阶段 4.2](#阶段-42-实测验收记录2026-12-23)、[阶段 4.3](#阶段-43-实测验收记录2026-12-23)、[阶段 5.1](#阶段-51-实测验收记录2026-12-23)、[阶段 5.2](#阶段-52-实测验收记录2026-12-24)、[阶段 5.3](#阶段-53-实测验收记录2026-12-24)、[阶段 6.1](#阶段-61-实测验收记录2026-12-24)、[阶段 6.2](#阶段-62-实测验收记录2026-12-24)、[阶段 6.3](#阶段-63-实测验收记录2026-12-24) |
| 格式族 A（Aseprite/TexturePacker/LibGDX/Spine 图集） | 阶段 5.1 格式能力矩阵与 `phase5_1::atlas_formats_parse_geometry_sequences_and_missing_dependencies`/`atlas_rotation_degrees_and_libgdx_index_sequences`，见[阶段 5.1 记录](#阶段-51-实测验收记录2026-12-23)；阶段 7 合成 Spine 图集+骨架包跨库移动与导出复验 |
| 格式族 B（Godot/Unity 描述） | 阶段 5.1 `phase5_1::godot_and_unity_descriptions_parse_dependencies_and_reparse_on_replace`，见[阶段 5.1 记录](#阶段-51-实测验收记录2026-12-23) |
| 格式族 C（文本/表格/字幕/文档及其定位） | 阶段 5.1 `phase5_1::documents_tables_subtitles_locations_search_and_acl`、`content_preview_title_access_table_budget_subtitles_and_unicode_search`、CLI/MCP `phase5_1`；阶段 5.2 字幕侧载/转写/时间定位，见[阶段 5.1](#阶段-51-实测验收记录2026-12-23)/[阶段 5.2 记录](#阶段-52-实测验收记录2026-12-24) |
| 格式族 D（SVG/HTML/PDF/压缩包与安全预算） | 阶段 5.1 `phase5_1::pdf_zip_opaque_formats_limits_and_tool_missing`、`zip_rejects_unsafe_entries_and_cleans_staged_archive`、`content_budgets_reject_incrementally`，CLI `phase5_1::cli_content_tool_missing_degrades_pdf_import_and_inspect`，见[阶段 5.1 记录](#阶段-51-实测验收记录2026-12-23) |
| 时间媒体族（视频/音频容器） | 阶段 5.2 记录（合成火花视频、字幕/转写/OCR/相似检索、试听、媒体索引检查点与降级），见[阶段 5.2 记录](#阶段-52-实测验收记录2026-12-24)；阶段 7 合成 MKV 两段音频/对白定位与恢复后重定位 |
| 模型/骨骼动画族（3D/Spine/Live2D） | 阶段 5.3 记录（glTF/GLB/OBJ、Spine 3.8/4.x、Live2D model3、内置渲染器与 `shiori-texture-thumb` 降级、导出复验），见[阶段 5.3 记录](#阶段-53-实测验收记录2026-12-24)；阶段 7 Spine/glTF 导入/检索/预览/跨库移动/源包导出 |
| 检索评估与安装 | 检索评估测试位于 `crates/shiori-core/tests/hybrid_search.rs`；[安装说明](../../packaging/release/INSTALL.md) |

### 未验证项

- **平台/部署**：Windows 原生构建与运行、Arch 实机 makepkg/pacman、GitHub Actions 实跑、真实跨主机网络与 TLS 终止代理未验证；完整版 release profile 发布工件（Linux/Windows/Arch）未重建。
- **模型/运行时**：真实外部模型供应商质量/延迟/计费未验证（联合流程使用本地确定性 HTTP provider stub）；真实专用 3D/Spine/Live2D 游戏引擎或运行时加载导出包未执行；真实内嵌字幕容器、旋转/SAR 容器样本与真实 VFR 容器链路未单独验证；模型视觉向量/跨模态重排未新增。
- **联合流程替代口径**：步骤 2 的“远程 UI”在本地自动流程中由带 `remote-ui` 标签的本地 API 会话替代，跨库移动与按清单导出经管理员/Hub 通道执行（MCP 不暴露多库工具，AI 无直接多库移动/交付工具）；真实远程 UI 操作与 AI 直接执行多库移动/交付未验证。
- **桌面/性能**：发布版桌面二进制与真实图形桌面原生 GUI 手工点击走查未执行（桌面五视图、多库只读视图、元数据冲突合并面板由前端单测/构建与桌面 Rust 桥接测试覆盖）；帧结构合并、库注册/跨库移动、租户管理无桌面 UI（由 CLI/API 提供）；未做大规模并发事件长轮询、快照/多库/多租户性能基准。

## 0.3.0 完整版复验记录（2026-12-24）

2026-12-24 对完整版阶段 4.1–7 进行独立复验：4 个只读审查子代理分别核对 4.1–4.3、5.1–5.3、6.1–6.3 与 7，主控执行全部构建、测试、回归与打包冒烟。环境：Linux 7.3.9-1-cachyos x86_64；`rustc 1.100.1`、`cargo 1.100.1`、Node.js v24.22.3、pnpm 12.29.0、`ffmpeg`/`ffprobe` n9.1；应用版本升级至 0.3.0，契约/文档版本 Core API v0.46、MCP v0.37、设计书 v0.36、实现与交付计划 v0.35、验收记录 v0.27，库 schema 保持 v23，MCP 工具 21 个（13/15/21），不新增工具或 schema 迁移。

### 复验发现与修复

| 问题 | 修复与回归 |
|---|---|
| 4.3 候选隐藏项与已清除叠加时先返回 `missing` 并携带版本/修订，候选预览返回 `asset_purged` 可区分状态；契约/MCP 文档仍写 `out_of_scope` | `candidates::resolve_item` 先判 ACL 隐藏并清空版本/修订，`preview_inner` 对隐藏项优先返回通用 `not_found`；统一 Core API §8.47–§8.49/§8.57 与 MCP `find_similar` 为 `not_found`；新增 `phase4_3::access_scope_is_independent_of_tags_and_collections_and_hides_purged_candidates`（同时覆盖标签/集合成员变化不改变访问范围） |
| 5.1 CSV/TSV 预览按 `row_count × column_count` 分配完整网格，ragged 大输入可致内存放大 | 仅物化 `limit` 可见行与稀疏单元格；新增 `phase5_1::ragged_csv_preview_only_materializes_the_visible_rows` |
| 5.1 验收记录声称测试 Spine 多页缺页依赖，实际批次仅测 Aseprite 缺纹理 | 在 `phase5_1::atlas_formats_parse_geometry_sequences_and_missing_dependencies` 增加多页 Spine 只给一页的失败项，断言逐项 `missing_dependency` 且同批其余 5 项成功 |
| 5.2 试听缓存命中仅检查 RIFF 前缀，损坏缓存会被返回并覆盖摘要；timed 限制文案仍写“属于 5.2B” | 缓存命中校验完整 PCM WAV 结构（RIFF/WAVE、`fmt ` 参数、`data` 边界与对齐）并与 `derived_outputs.content_sha256` 比对，不一致重新抽取；更新过期限制文案；`phase5_2b::media_index_subtitles_transcription_ocr_search_audition_and_version_isolation` 新增翻转字节/截断缓存重建断言 |
| 5.3 Live2D moc3 要求自定义合成头/摘要，真实 Cubism moc3 被拒绝；二进制模型包带贴图时 profile 未列贴图，能力与 `content.preview` 不一致 | moc3 校验改为公共 `MOC3` magic、版本字节 1–4、最小 64 字节头部（不解码负载），Core/MCP 夹具改用真实布局；二进制模型报告扫描包内 PNG 填充 `texture_files`/`texture_count`，`render_state.fallback=shiori-texture-thumb`、`preview_state = partial` 与 `content.preview`/`previews.model` 一致；扩展 `phase5_3::model_binary_package_reports_and_opaque_unknown` |
| 6.2 failover 在旧 Core 在线但库目录不可见时绕过锁证明并关闭旧 Core | `shiori-hub` 在目录不可见时先返回 `write_ownership_unverified` 且不请求关闭或修改注册，等待路径同样拒绝；CLI `phase6_2::failover_requires_verified_write_ownership_release` 增加在线旧 Core + 不可见目录回归；同步 Core API §8.67 语义 |
| 7 未来 schema 测试仅覆盖 `library.json` 超前，未覆盖 `schema_migrations` 超前 | `phase7::historical_migration_failure_rolls_back_and_newer_schema_exits_code_4` 增加元数据 v23、数据库迁移 24 的退出码 4/无写入/无备份断言 |
| 7 联合流程以本地 API 会话/管理通道替代远程 UI、AI 多库移动与 AI 导出；发布检查表错误勾选当前发布工件 | 保留历史阶段记录不改写；阶段 7 记录新增联合流程替代口径；发布检查表改为当前 release profile 工件未重建、仅 0.3.0 debug 工件校验/冒烟通过 |

### 0.3.0 自动验证结果

| 项目 | 命令 | 实际结果 |
|---|---|---|
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查全部通过；应用版本 0.3.0；Core API v0.46、MCP v0.37、设计书 v0.36、实现计划 v0.35、本记录 v0.27；库 schema v23；MCP 工具 21 个（13/15/21）；含 `shiori-hub` 成员与 Tauri 对齐 |
| 格式检查 | `cargo fmt --all -- --check` | 通过（退出码 0） |
| 静态检查 | `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：610 项，0 失败（`shiori-api` 31；`shiori-core` 397，含 `phase4_3` 19、`phase5_1` 12、`phase7` 5、`phase6_3` 9；`shiori-hub` 11；`shiori-cli` 59；`shiori-desktop` 48；`shiori-mcp` 64）；0 ignored |
| 阶段 7 专项与跳过路径 | `cargo test -p shiori-core --test phase7 --locked -- --nocapture`；空 `PATH` 直接运行 phase7 测试二进制 | 5 项通过；本机 FFmpeg n9.1 可用，无跳过；空 `PATH` 输出 4 条 `SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable`（时间媒体段跳过）且 5 项仍通过 |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 157 项通过，0 失败；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 桌面 Rust / Tauri 构建 | `cargo test -p shiori-desktop --locked`；`pnpm --dir apps/desktop tauri build --debug --no-bundle` | 48 项通过；debug 桌面二进制 0.3.0 构建通过 |
| 调试工件打包、校验与冒烟 | `node scripts/package-release.mjs --target linux-x64 --bin-dir target/debug --out-dir .scratch/acceptance-0.3.0-final/release --commit testcommit --generated-at 2026-12-24T00:00:00Z --json`；`--verify ... --extract-dir ... --json`；`node scripts/release-smoke.mjs --bin-dir ... --platform linux --timeout-seconds 120 --output ...` | 归档 `shiori-0.3.0-linux-x64.tar.gz`（13 条目，SHA-256 `3c5567276689d85ebdde5df4c83a5fa123e8feff5985bbb8ad4478bb73967559`）；`SHA256SUMS` 12 文件校验通过；冒烟 `version=0.3.0`（CLI/Core/Search/MCP 一致）、`search_binary.version=0.3.0`、`help_ok=true`、schema 23、stdio/HTTP 首搜通过（debug 工件，非 release profile） |

### 未验证项（0.3.0 复验口径）

沿用阶段 7 未验证项：Windows 原生构建/运行、Arch 实机 makepkg/pacman、GitHub Actions 实跑、真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实跨主机/TLS 终止代理、发布版桌面二进制与原生 GUI 手工走查、完整版 release profile 发布工件重建均未执行；阶段 7 联合流程中的远程 UI 确认、AI 多库移动/交付为 API/管理通道替代验证（MCP 不暴露多库工具）；`shiori-search` 复核针对返回项的自洽性与可见候选/版本/字段一致性，不重算完整本地匹配集；Live2D 仅校验公共 moc3 头，不解码姿态；真实 Cubism moc3 包仅按头部格式验收，未在 Cubism 运行时加载。

## 导入大图与预览预算修复（2026-12-25）

2026-12-25 修复桌面导入大图被 `pixel_limit_exceeded` 频繁拒绝以及规则网格手动微调需要逐项填写全部参数的问题。应用版本保持 0.3.0；契约/文档版本更新为 Core API v0.49、MCP v0.40、设计书 v0.38、实现与交付计划 v0.35、验收记录 v0.28；库 schema 保持 v23；MCP 工具面 21 个（13/15/21）不变；无新 MCP 工具或 schema 迁移。

### 原因与修改

| 问题 | 修改 |
|---|---|
| 源 PNG 总像素上限 16,777,216，6144×6144（37,748,736 像素）等大图在检测/预演/提交前失败；错误仅显示“源图像素超过解码上限”且不提供实际尺寸 | `MAX_SOURCE_PIXELS` 提高至 64×1024×1024（67,108,864 = 8192²，单边 8192 与文件 64 MiB 不变）；源图超限错误 details 增加 `source_width`/`source_height`；RGBA 解码复用解码缓冲区避免第二份整图拷贝；单帧预览画布上限同步为最大边 8,256、总像素 67,633,152；桌面 `describeError` 区分源图超限与预览画布超限并显示实际尺寸/上限与下一步 |
| 预览画布超预算与源图解码上限共用 `pixel_limit_exceeded`，且草稿 `filmstrip`/`slot_overlay` 超预算会使整个条目预演失败 | `assets.import.plan` 草稿预览超画布预算时：`slot_overlay`/`contact_sheet` 尝试 1–16 列中可容纳列数，仍不可容纳或 `filmstrip` 超限则跳过该预览并追加 `draft_preview_skipped` 警告（details 含 `kind`、`max_dimension`、`max_pixels`），条目仍成功并可导入；`detect` 候选过滤改为只要某槽位叠加布局可容纳即保留候选；语义分析分段 payload 继续使用保守的 8192/16,777,216 预算，不受源图预算调整影响 |
| 手动微调规则网格需同时填写列数、行数、原点、单元格宽高、间隙，修改行列后不自动重算或原点变化后仍沿用旧单元尺寸 | 桌面 `FrameStructureEditor` 默认只展示列数、行数、顺序，按源图尺寸与原点/间隙自动计算单元格宽高并显示每格尺寸与右/底余量；原点/间隙/行列变化在自动模式下即时重算，修改单元格自动切换手动模式，“按源图重算单元格”可恢复；高级原点/单元格/间隙折叠展示（无源图尺寸时展开）；修改行列时同步默认序列槽位键；源图尺寸来自检测结果（超限错误也可恢复）。（v0.29 起规则网格进一步固定整图均分、不暴露偏移/间隙，见下节） |
| 手动微调时每次输入都触发完整 `assets.import.plan`，大图反复解码/渲染导致预演很慢 | 手动编辑页签暂停自动预演，参数编辑和自动计算即时生效，点击“刷新当前条目”才生成草稿预览（离开手动页签恢复自动预演）；Core 预览渲染增加整图/不透明行快速拷贝、按行填充背景，解码像素用 `Arc` 共享避免整图克隆，并按内容哈希维护 256 MiB LRU 解码缓存以复用重复预演的 RGBA；开发 profile 对 `png`/`flate2`/`miniz_oxide`/`fdeflate`/`zlib-rs`/`crc32fast`/`sha2` 启用 `opt-level = 2`。（v0.29 起改为 350ms 防抖自动刷新，见下节） |
| 预演按整个上传批次一次规划所有条目，修改单个条目或选择条目都要重新预演整批，多文件时尤其慢 | `assets.import.plan` 增加 `preview_options.render_previews`（默认 `true`，`false` 时完成校验与草稿创建但跳过草稿预览渲染）；桌面改为逐条目预演：每个条目独立调用单条目计划并缓存结果（按上传身份+路径+清单指纹+预览参数区分），只为当前选中/变更条目生成预览，非当前条目按需以 `render_previews=false` 校验，切换/编辑某条目不再重算其他条目；正式提交仍按上传批次生成一个 `render_previews=false` 的批次草稿并提交批次任务，保持上传会话一次性消费与批量任务语义 |

### 自动与本地验证结果

| 项目 | 命令或任务 | 实际结果 |
|---|---|---|
| 格式与静态检查 | `cargo fmt --all -- --check`；`cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：617 项，0 失败（`shiori-api` 31；`shiori-core` 402；`shiori-hub` 11；`shiori-cli` 59；`shiori-desktop` 50；`shiori-mcp` 64）；0 ignored |
| 新增回归测试 | `cargo test -p shiori-core --locked --lib media::tests`；`cargo test -p shiori-core --test import_preview --locked draft_preview_over_budget_is_skipped_without_failing_import_plan`；`cargo test -p shiori-core --test import_preview --locked import_plan_can_skip_draft_preview_rendering` | 通过：源像素上限接受超过旧上限的 4096×4097 且维度超限错误带 `source_width`/`source_height`；内容哈希解码缓存复用同一 `Arc` 像素缓冲；2048×2048 的 16×16 网格计划成功，仅保留 `slot_overlay` 并记录 `draft_preview_skipped`（filmstrip）；`render_previews=false` 计划 `draft_previews` 为空且草稿可正常提交导入成功 |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 162 项通过，0 失败；`vue-tsc --noEmit` 与 Vite 构建通过（含 `autoGridCell` 与源/预览超限错误文案断言） |
| 真实大图本地验证 | 临时库 + 新构建 Core/CLI，上传 `.scratch/测试用纹理/Tx_Fire_Ring_01.png`（6144×6144）与 `Tx_Fire_directional_01.png`（3000×2048）后执行 `shiori asset detect`、`shiori import plan` | 检测成功返回 6 个候选（含 `detected-1 3x3` 与 `single`）；6144² 单图 `single` 计划成功，草稿 `frame` 预览 6160×6176；45 帧 3×15 网格计划成功，`slot_overlay` 6176×6503，filmstrip 单边超过 32,768 被跳过并记录 `draft_preview_skipped`；3000×2048 2×2 网格计划成功。本地 debug CLI 实测 6144² 单图计划约 3.5s（首次）/3.2s（缓存后，优化前 10–14s），3000×2048 2×2 网格约 1.0s |
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查通过；应用版本 0.3.0；Core API v0.49、MCP v0.40、设计书 v0.38、实现计划 v0.35、本记录 v0.28；库 schema v23；MCP 工具 21 个（13/15/21） |

### 未验证项

沿用 0.3.0 复验未验证项；本轮未重新执行 Tauri 桌面二进制构建、release profile 工件打包与原生 GUI 手工走查，Windows/Arch/CI 与真实外部模型均未执行。

## 自动检测与自动预演优化（2026-12-25）

2026-12-25 修复自动检测准确率低、规则网格候选附加不必要偏移/间隙以及手动微调需手动点击刷新预演的问题。应用版本保持 0.3.0；契约/文档版本更新为 Core API v0.50、MCP v0.41、设计书 v0.39、实现与交付计划 v0.36、验收记录 v0.29；库 schema 保持 v23；MCP 工具面 21 个（13/15/21）不变；无新 MCP 工具或 schema 迁移。

### 原因与修改

| 问题 | 修改 |
|---|---|
| 自动识别准确率低：旧 Alpha 投影/自相关候选在人工录入的 150 个特效素材参考集（66 个规则网格、84 个单图）上仅 6/66 命中原行列，且候选常带内容包围盒原点与间隙/周期偏移，无法直接按整图行列切帧；不透明黑底网格完全不参与检测 | `crates/shiori-core/src/detect.rs` 重写规则网格检测：Alpha 像素占比 ≥5% 时以 Alpha、否则以四角中位背景色差值作为前景，计算全图列/行前景投影、最大边 384px 缩略前景图与全分辨率前景位图；枚举列/行切分数（`1..=min(64, 边长/16)`），内部边界需在前景投影低谷或低谷加边界跳变时视为有效缝隙，候选单元格需活跃比例 ≥0.70 且 12×12 缩略前景 Pearson 一致性 ≥0.25（单轴无缝隙时仅接受另一轴有效缝隙且一致性 ≥0.50、显著高于不切分回退的候选）；仅输出整图均分规则网格（`origin [0,0]`、`gap [0,0]`、`cell [floor(W/columns), floor(H/rows)]`，余量为右侧/底部边距），不生成偏移/间隙候选，支持不透明黑底网格；以全分辨率前景位图判定 `empty_keys`（保留仅微弱非透明像素的保持帧）；保留原有预览画布预算过滤。本地参考集离线对照：网格 top-1 命中 65/66（仅一例全出血不透明网格将 4×4 判为 2×4），单图误报警告 2/84（其中一例视觉上为 2×2 烟雾贴图）；旧算法同一批数据为 6/66 网格命中。参考集与脚本仅位于 `.scratch/`，不随仓库提交。 |
| 规则网格手动微调仍显示并可保留原点/单元格/间隙，切换识别候选后旧偏移残留导致不必要偏移 | 桌面 `FrameStructureEditor.vue` 规则网格仅保留列数、行数、顺序与空槽键；按源图尺寸整图均分自动推导单元格并显示右侧/底部余量，提交时固定 `origin=[0,0]`、`gap=[0,0]`，同步默认序列槽位键；无源图尺寸时退化为手动填写单元格宽高；`autoGridCell` 改为仅按整图行列向下取整并忽略旧偏移字段，新增/更新 `frameStructure.test.ts`。 |
| 手动微调页签暂停自动预演，每次都要手动点击刷新 | 移除 `autoPlanPaused` 与手动页签暂停逻辑；列行或帧参数变化后经 350ms 防抖自动调用当前条目的 `assets.import.plan` 并刷新左侧草稿（保留“立即刷新预演”按钮与更新中/已修改状态提示）；沿用逐条目标记/缓存与 Core 预览快速路径、解码缓存的性能优化。 |

### 自动与本地验证结果

| 项目 | 命令或任务 | 实际结果 |
|---|---|---|
| 格式与静态检查 | `cargo fmt --all -- --check`；`cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告） |
| 全量 workspace 测试 | `cargo test --workspace --locked` | 通过：619 项，0 失败（`shiori-api` 31；`shiori-core` 404；`shiori-hub` 11；`shiori-cli` 59；`shiori-desktop` 50；`shiori-mcp` 64）；0 ignored |
| 新增/更新检测回归测试 | `cargo test -p shiori-core --test content_stage3 detect --locked`；`cargo test -p shiori-cli --test content detect --locked` | 通过：新增不透明黑底 3×2 网格检测（`luminance projection 3x2`、`origin [0,0]`、`cell [60,60]`、`gap [0,0]`、6 槽位）与 64 位前景位图跨字边界微弱像素判定单元测试（`foreground_bitmap_finds_faint_pixels_across_word_boundaries`）；合成图、不等边距/不可整除/方向行/保持帧/预乘、Sample A 与 CLI 检测断言更新为整图均分且不含偏移；全分辨率位图空槽判定保留微弱非透明帧 |
| 本地人工标注参考集对照 | `.scratch/ref-bench/bench_new.py` 通过真实 Core `asset detect` 对 150 张本地特效素材（66 个手工网格、84 个手工单图）比较 top-1 候选 | 旧算法基线：网格精确命中 6/66；新算法：网格 top-1 精确命中 65/66 且全部 `origin [0,0]`、`gap [0,0]`、`cell` 为整图向下取整；单图误报网格 2/84（`Tx_Burst_radial_04` → 2×1、`Tx_Smoke_08` → 2×2；后者视觉上为 2×2 烟雾贴图，标签属参考集噪声）；唯一网格未命中为全出血不透明网格 `Tx_electricity_07`（4×4 被 2×4 取代，4 个方向边界无前景缝隙） |
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 162 项通过，0 失败；`vue-tsc --noEmit` 与 Vite 构建通过（含 `autoGridCell` 整图均分/忽略旧偏移断言） |
| 版本/契约/工具面/schema 对齐 | `node scripts/check-versions.mjs --json` | `ok: true`，38 项检查通过；应用版本 0.3.0；Core API v0.50、MCP v0.41、设计书 v0.39、实现计划 v0.36、本记录 v0.29；库 schema v23；MCP 工具 21 个（13/15/21） |

### 未验证项

沿用 0.3.0 复验未验证项；本轮未执行原生 GUI 手工走查（自动刷新交互通过前端单测、类型检查与构建验证），也未重新构建发布版桌面二进制或 release profile 工件；Windows/Arch/CI、真实外部模型与真实 TLS/跨主机部署均未执行。自动检测对全出血无缝隙网格仍可能漏分（如参考集中的 4×4 不透明网格），按契约回退为其它候选或 `single`，人工可在“手动微调”中修正行列。

## 素材库缩略图与详情弹窗改版（2026-12-25）

2026-12-25 调整素材库素材卡片与详情呈现。应用版本保持 0.3.0；契约、库 schema、MCP 工具面不变。

### 原因与修改

| 问题 | 修改 |
|---|---|
| 搜索卡片以 `previews.read` 返回的联络表/帧条 PNG 作为缩略图，单帧静态图在 4 列联络表中仅占 1 列，预览图右侧/底部大量透明区域叠加 `.checker` 底色，卡片大部分是空白棋盘格 | `stores/previews.ts` 保留 `previews.read` 返回的 `PreviewManifest`；新增 `core/thumbnail.ts` 的 `previewContentCrop`，按各帧 `preview_rect` 与 16px 标签区计算有效内容包围盒（排除尾部空列与外边距），`Thumbnail.vue` 使用 SVG `viewBox` 裁剪显示并改为中性底色；卡片网格密度调整为 `sm:2 / lg:3 / 2xl:4` 列；预览缺失或无法裁剪时回退原图并保持占位提示 |
| 详情面板在宽屏占用右侧一列、窄屏落到页面最下方，需要滚动查看 | `LibraryAssetsTab.vue` 将素材详情改为居中 modal 弹窗（`min(78rem, 100vw-2rem)` 宽、最高 92vh，内部滚动），点击卡片打开并聚焦关闭按钮，支持关闭按钮/遮罩关闭；关联资产跳转仍在弹窗内切换；移除右侧/底部详情布局与滚动定位 |
| 详情主体以操作面板和字段表格为主，多帧网格资产不能播放，预览与播放参数必须切换预览类型/序列才能查看 | 重写 `AssetDetailPanel.vue` 为“展示 + 数据优先、操作次之”的布局：左侧新增 `AssetMediaStage.vue`，用 `PlaybackStage` 大尺寸舞台显示当前帧；多帧资产提供播放/暂停、上一帧/下一帧、进度拖动、序列切换、底色切换与可点击帧缩略图（来自 `slot_overlay` 清单，点击跳转序列位置或按帧键查看），按 `version.sequences` 的 fps/逐帧时长与 loop 动画播放；右侧展示标题/摘要/描述/标签与“资产数据”（尺寸、帧结构、网格参数、播放、透明、源文件、位置、版本、修订、时间）、播放序列列表、可折叠帧明细与更多技术信息；`元数据与编辑`、`机器建议`、`修订历史`、`操作与交付`（移动/回收站/恢复版本/导出/另存）移至下方标签页；`PlaybackStage` 新增 `bare`/`maxWidth`/`maxHeight` 并支持 `frame` 单帧清单回退；新增纯逻辑 `core/assetFacts.ts` 与 `core/thumbnail.ts`，并补充 `playbackStage` 单帧用例 |

### 自动与本地验证结果

| 项目 | 命令或任务 | 实际结果 |
|---|---|---|
| 前端测试与构建 | `pnpm --dir apps/desktop test`；`pnpm --dir apps/desktop build` | 171 项通过，0 失败（`core/thumbnail.test.ts` 4 项、`core/assetFacts.test.ts` 5 项、`core/playbackStage.test.ts` 新增单帧清单用例）；`vue-tsc --noEmit` 与 Vite 构建通过 |
| 裁剪渲染与详情交互本地验证 | `.scratch/ui-check/` 合成联络表 PNG + Firefox 无头截图；临时 Core（复制 `.scratch/desktop-e2e-run/library` 升级到 v23）+ Vite dev bridge 在 1120×720 下实测 | 裁剪后单帧卡片仅显示含编号的单元格并居中；网格资产详情弹窗显示大舞台、播放/上一帧/下一帧/进度条、8 槽帧缩略图与资产数据/播放序列，点击播放后帧号与进度推进（1/7→2/7→7/7 结束），点击帧缩略图跳转到对应帧，静态图资产显示单帧预览与完整数据并隐藏播放控件 |

### 未验证项

沿用 0.3.0 复验未验证项；本轮未执行 Tauri 原生 GUI 手工走查（裁剪渲染与详情交互以浏览器无头/本机预览验证），未改变 Core/契约/MCP/schema。

## 代码结构重构复验（2026-12-26）

### 范围

在不改动功能的前提下整理源码布局：把过大的文件按职责拆小、把平铺的模块按领域归组、删除没有任何引用的文件。不改函数体、接口、契约、库 schema、错误码与 MCP 工具面；应用版本与 Core API/MCP/设计书/实现计划版本不变。

| 范围 | 重构前 | 重构后 |
|---|---|---|
| `shiori-api` | `methods.rs` 6,553 行 | `methods/` 按 API 家族分 28 个文件，`mod.rs` 以 `pub use self::x::*;` 保持 `shiori_api::X` 扁平路径 |
| `shiori-cli` | `main.rs` 12,568 行 | `main.rs` 46 行；`cli/` 每个命令族一个模块（21 个），`cli/args/` 为 clap 定义 |
| `shiori-core` | 11 个 2.5k 行以上的命令族单文件（`analysis.rs` 13,900 行、`search.rs` 8,863 行等）与根目录 65 个平铺 `.rs` | 每个命令族一个目录并按阶段拆分（`analysis/`、`search/`、`backup/`、`assets/`、`timed/`、`export/`、`content/`、`transfer/`、`approvals/`、`save_as/`、`import/`）；平铺模块归入 `process/`、`storage/`、`library/`、`metadata/`、`access/`、`preview/`、`jobs/`、`collab/`，其余并入对应命令族目录；根目录只剩 `lib.rs`、`main.rs`、`samples.rs`、`test_support.rs` 与 `bin/` |
| `shiori-mcp` | `tools.rs` 3,757 行、`schema.rs` 1,771 行 | `tools/`（`mod.rs` 为 `tools/call` 分发与输出信封，107 行；12 个按工具族划分的文件，`text.rs` 为共用格式化）；`schema/`（`defs.rs` 工具面、`fragments.rs`、`validate.rs`、`validate_tools.rs`） |
| 桌面前端 | `core/types.ts` 2,075 行；`components/` 根目录 26 个组件；`core/` 根目录 26 个模块 | `core/types/` 19 个家族文件加 `index.ts`；`components/ui/`（通用控件）、`components/library/`（资产详情面板），导入与设置专用组件并入既有 `components/import/`、`components/settings/`；`core/` 根目录剩 10 个模块，其余归入 `core/assets/`、`agents/`、`approval/`、`import/`、`shell/` |
| 桌面 Tauri | `src-tauri/src/lib.rs` 2,263 行 | `lib.rs` 1,231 行（`ALLOWED_METHODS`、状态、Tauri 命令、`run()` 与单元测试）；`src-tauri/src/core/`（进程生命周期、路径解析、错误构造） |
| 无引用文件 | `components/AssetPreviewPanel.vue`、`AssetSearchForm.vue`、`RestoreAssetPanel.vue` 与 `core/lifecycle.ts` 在 `src/` 内没有任何导入方 | 删除（连同 `lifecycle.test.ts` 的 2 项测试） |

拆分方法：按顶层条目移动代码，只调整可见性限定符与 `use` 语句；每个 Rust 拆分都用逐条目文本比对确认原文件的每个顶层条目在拆分后原样存在。集成测试目录 `crates/*/tests/` 与函数体内部结构未改动。

### 路径变化对照

本节之前的各记录保留写入当时的文件路径，按下表对照现行位置：

| 记录中的路径 | 现行位置 |
|---|---|
| `crates/shiori-core/src/db.rs` | `crates/shiori-core/src/storage/db.rs` |
| `crates/shiori-core/src/detect.rs` | `crates/shiori-core/src/assets/detect.rs` |
| `crates/shiori-core/src/retention.rs`、`maintenance.rs` | `crates/shiori-core/src/assets/retention.rs`、`crates/shiori-core/src/library/maintenance.rs` |
| `crates/shiori-core/src/search_service.rs`、`search_service_core.rs` | `crates/shiori-core/src/search/` 下同名文件 |
| `crates/shiori-cli/src/main.rs`（命令实现与其单元测试） | `crates/shiori-cli/src/cli/` 对应命令族模块 |
| `crates/shiori-mcp/src/schema.rs`、`tools.rs` | `crates/shiori-mcp/src/schema/`、`crates/shiori-mcp/src/tools/` |
| `apps/desktop/src/core/playbackStage.ts` | `apps/desktop/src/core/assets/playbackStage.ts` |
| `apps/desktop/src/components/PlaybackStage.vue` | `apps/desktop/src/components/ui/PlaybackStage.vue` |
| `apps/desktop/src/views/StatusView.vue` | `apps/desktop/src/components/settings/StatusView.vue` |
| `apps/desktop/src/core/lifecycle.ts` | 已删除（无引用） |

随路径调整的测试与脚本：`scripts/check-versions.mjs` 读取源码的两个路径改为 `crates/shiori-core/src/storage/db.rs` 与 `crates/shiori-mcp/src/schema/defs.rs`；`apps/desktop/src/core/methods.test.ts` 读取 Tauri `lib.rs` 断言 `admin.shutdown` 由桥接直接调用，该调用移入 `src-tauri/src/core/mod.rs` 后测试改为读取新位置，断言不变。

### 自动验证结果

| 命令 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `cargo test --workspace --locked` | 619 项通过（`shiori-api` 31、`shiori-core` 404、`shiori-hub` 11、`shiori-cli` 59、`shiori-desktop` 50、`shiori-mcp` 64），与 `main` 基线一致 |
| `pnpm --dir apps/desktop test` | 169 项通过（`main` 的 171 项减去被删模块的 2 项） |
| `pnpm --dir apps/desktop build` | 通过（含 `vue-tsc --noEmit`） |
| `node scripts/check-versions.mjs --json` | 38 项通过 |

### 未验证项

与 0.3.0 复验口径相同：Windows 原生构建/运行、Arch 实机、GitHub Actions 实跑、真实外部模型、真实专用模型运行时、真实跨主机/TLS、发布版桌面二进制与原生 GUI 手工走查均未因本次重构重新执行；重构后的源码树只在本地 Linux 完成上表验证。

## 0.3.1 优化迭代验收记录（2026-12-26）

### 范围与基线

- 分支基线：在 `feat/0.3.1-optimization`（基于结构重构分支）实施；应用版本 `0.3.1`；库 schema 保持 v23；MCP 工具面保持 21 个、档位可见 13/15/21。
- 决策：P1-5 采用方案 B，不新增 `list_collections` 工具（空集合仍经 CLI/桌面 `collections.list` 查看）；P2-2 `category` 词法索引（schema v24 / 快照 v3）延后为独立里程碑；P0-3b 读池/跨请求快照缓存因 P0-3a 已达标暂不引入。
- 文档版本：Core API v0.51、MCP v0.42、设计书 v0.40、实现与交付计划 v0.37、验收记录 v0.32。不修改权威数据模型、既有错误码语义或工具数量。

### 范围与实现要点

| 项 | 行为要点 | 测试/证据 |
|---|---|---|
| P0-1 MCP 传输兼容 | `tools/call` 与 `resources/read` params 接受并忽略可选 `_meta`（任意值类型，不转发 Core）；除 `name`/`arguments`/`_meta` 与 `uri`/`_meta` 外未知键仍 `-32602`；`initialize`/`tools/list`/`resources/list`/`ping` 继续宽容忽略多余 params；`arguments` 层校验不变 | MCP `params_meta` 1 项 |
| P0-2 worker 降频与对账 | 空闲轮询 `IDLE_SLEEP` 100ms；版本统计/预览对账 2s、媒体修复 2s、搜索漂移全量扫描 10s（轻量计数每轮运行；`search_documents_reconcile` 触发仍立即重建）；版本统计/预览对账改集合 SQL；`repair_missing_content` SQL 排除 primary PNG | Core `worker_reconcile` 4 项 |
| P0-3a 快照批量读取/轻量 facets | 快照加载批量读取；无 provider 时跳过无语义/OCR/向量工作；轻量 facets 与批量预览状态读取 | Core `snapshot_batching` 1 |
| P1-1 中文停用词 | `与`/`和`/`或`/`的` 等作为片段分隔符；停用词切出的单字片段保留（`拖尾与风`→`拖尾`/`风`、`红色的光`→`红色`/`光`、`红与灰`→`红`/`灰`）；独立单字保持；受控别名后残留孤立单字仍丢弃（`灰白色`→别名 `灰白` 不产生 `色`）；长词中未由停用词切出的孤立单字仍不单独成词 | Core `search.rs::chinese_stopword_splits_keep_single_char_terms_and_retrieve` |
| P1-2a 桌面首屏与预览读取 | facets 单次请求 `["tags","series","category"]` 按事件代际缓存（慢请求期间事件代际变化后补发最新请求）；`events.assets` 刷新 200ms 去抖；`Thumbnail` 支持 `lazy`（卡片视口加载、内联立即显示、详情默认立即加载）；`previews.read` 缓存命中且派生摘要已记录时不无条件更新 `derived_outputs`，缓存读取只计算一次 SHA-256；搜索预览索引仅在内容变化时更新 | Core `preview_read_cache` 1、前端 `debounce` 2、`facets` 3、`facets` store 2、`thumbnail` 用例 |
| P1-2b 预览缩略变体 | `previews.read`/搜索预览/`PreviewRef` 增加可选 `max_size`（16–2048，越界 `invalid_request`/`out_of_range`）；最长边超限时确定性面积平均（box filter、预乘 alpha）缩小且不放大；`PreviewManifest`/`preview_id`/完整缓存 PNG 不变；已提交缩略图缓存 `derived/previews/thumbs/<preview_id>_<max_size>.png`，`derived_outputs` 记 `output_kind='preview_thumbnail'`、`cache_key='thumb_<preview_id>_<max_size>'`、`manifest_json={"source_preview_sha256":"<完整预览 SHA>"}` 绑定完整预览摘要并参与 GC 引用/索引重建清空（重建与 GC 递归清理 `derived/previews/thumbs/`）；源摘要或缩略文件摘要不一致/损坏时重新生成缩略图；草稿仅内存降采样；搜索内联与 `preview_ref` 应用上限，完整缓存/索引仍记完整 PNG 摘要；桌面预览缓存键按 `preview_id:max_size\|full` 分离，搜索卡片默认 `max_size=256` | Core `preview_thumbnail` 4 项、前端 `previews` store 2 项 |
| P1-3 描述与补丁提示 | MCP 全部工具 input property description 补齐（结构约束不变）；`update_metadata.patch` 仍为无约束对象，description 列出可写标量/数组、`tags_add/remove`、`relations_add/remove`（`{kind, asset_id}`，kind `variant_of`/`alternative_to`/`references`，`derived_from` 留给另存）、`collections` 仅经 `update_collections`、未知/只读键逐项 `invalid_request`/`field_not_writable`；Core `parse_patch` 对 `tags`/`relations`/`collections` 误用给出可操作消息，保持 `details.field` 与 `reason='field_not_writable'` | MCP schema/现有工具测试；Core 元数据测试 |
| P1-4 `category` 过滤与 facet | `SearchFilters.category` trim 后精确匹配权威 `metadata.category`，缺失/空串/空白不匹配；非字符串 `invalid_request`/`field=category`/`reason=invalid_type`；ACL 字段不可读 `out_of_scope`/`field_out_of_scope`/`field=category`；`find_similar.filters` 同样支持；`facets.list` 显式字段增加 `category`（`Enum`，空白计入 `unknown_count`，默认 12 项不变）；CLI `search --category`、桌面分类输入与 facets 获取 | Core `category_filter_facets` 5、MCP `category_filter_facet` 2、CLI `metadata_admin` 搜索用例 |
| P1-5 集合结果 `name` | `CollectionOperationResult` 增加可选 `name`（`None` 不序列化）：create 成功（含 `dry_run`）返回规范化名称；rename 成功/unchanged/would_unchanged/仅改 description 返回最终或当前名称；delete/成员操作与失败项缺省；冲突 `error.details.current.name` 不变；MCP/CLI 文本在 `revision=<n>` 后追加 ` name=<name>` | Core `collections_result_name` 1、MCP `collections_name` 1、CLI `phase031_collections` 1 |
| P1-6 内联可观察性 | `SearchResult`/`FindSimilarResult` 增加可选 `inline_preview_returned`/`inline_preview_omitted`（仅 `preview.inline=true` 且存在预览处理时返回；`omitted>0` 时 `truncated=true`，`truncation_reasons` 保留既有原因）；MCP 文本摘要新增 `inline_preview: returned=X omitted=Y` 行，instructions 明确每卡独立预览（非跨卡总拼图）、图片块紧跟卡片文本块与 `resource_link` 顺序、`resources/read` 直接读取、`resources/list` 静态空列表、预算耗尽剩余卡只保留 `preview_ref`/`resource_link`、资产内容不可信 | Core `search_preview_counts` 3、MCP `preview_observability` 2 |
| P2-1 代表性帧选择器 | `FrameSelector` 枚举 `representative`；`PreviewsGetParams`/`CandidatesPreviewParams` 可选 `frame_selector`；仅 `kind=frame` 允许（否则 `frame_selector_not_allowed`），与 `frame_key` 冲突返回 `frame_selector_conflict`；回退顺序：最新 `version_stats` 派生 `representative_frame`（存在、非空字符串、在 FrameMap 且 `!empty`）→ 默认序列首个非空帧 → FrameMap 首个非空帧 → `f00` → 首帧；帧表为空走既有错误；`single` 保持 `f00`；候选预览显式选择器/帧键时不使用捕获帧键，否则沿用捕获帧键；搜索预览不支持 selector；MCP `get_previews`（资产/候选模式）、`manage_candidates` preview、CLI `preview get`/`candidate preview`/`hub preview get --frame-selector representative` | Core `preview_frame_selector` 1、MCP `frame_selector` 1、CLI `frame_selector` 1 |
| P2-3 文档小修 | `resources/list` 静态空列表说明在 §2.4 与 instructions/§5 同步；`category` 词法索引未在当前迭代实现，明确延后 | 文档与 `check-versions` |

### 性能 before/after

同脚本 `.scratch/perf/bench.py`（不提交），合成 150 个 64×64 PNG；release 0.3.0 旧二进制（保留在 `.scratch/perf/old-bin/`，不提交）对比 0.3.1 新二进制；机器本地 2026-12-26：

| 指标 | 0.3.0 | 0.3.1 |
|---|---|---|
| 空闲 worker 单核 CPU（派生开启） | 67.19%（进程 67.79%） | 0.40%（进程 1.40%） |
| 空闲 worker 单核 CPU（派生暂停） | 0.60%（进程 1.60%） | 0.40%（进程 1.60%） |
| `assets.search` 空条件 limit 24 median | 95.38ms（派生暂停 45.51ms） | 5.08ms（派生暂停 5.80ms） |
| `assets.search` + contact_sheet preview median | 99.80ms（45.99ms） | 9.82ms（10.16ms） |
| `facets.list`（tags, series） median | 95.75ms（45.54ms） | 5.05ms（5.03ms） |
| 连续 `previews.read` 8 张总时长 median | 117.60ms（40.73ms） | 40.67ms（40.76ms，约 5ms/张） |

说明：0.3.1 空闲 worker CPU 三次本地复测范围为 0.40%–1.20%（进程 1.40%–2.40%），`assets.search` 为 5.08–10.18ms（派生暂停 5.06–5.80ms），`facets.list` 为 4.58–5.11ms，`previews.read` 8 张为 40.67–40.98ms；上表取最终代码 release 二进制最后一次，搜索/facets 存在本地调度抖动。补充（独立测量口径，与上表脚本不同，不与上表混用）：P0-3a 单独验证的 release 构建中，150/600 素材的 `assets.search` median 为 5.97ms/19.63ms，`facets.list` median 为 1.68ms/6.64ms。

### 自动验证结果

| 命令 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `cargo test --workspace --locked` | 656 项通过（`shiori-api` 31、`shiori-core` 430、`shiori-cli` 61、`shiori-desktop` 50、`shiori-hub` 11、`shiori-mcp` 73） |
| `pnpm --dir apps/desktop test` | 179 项通过 |
| `pnpm --dir apps/desktop build` | 通过（含 `vue-tsc --noEmit`） |
| `node scripts/check-versions.mjs --json` | 38 项通过（应用版本 0.3.1、文档版本与引用对齐、库 schema 23、MCP 工具面 21/13/15/21） |

新增测试文件：Core `worker_reconcile`（4）、`snapshot_batching`（1）、`preview_read_cache`（1）、`preview_thumbnail`（4）、`preview_frame_selector`（1）、`search_preview_counts`（3）、`category_filter_facets`（5）、`collections_result_name`（1）；MCP `params_meta`（1）、`collections_name`（1）、`frame_selector`（1）、`category_filter_facet`（2）、`preview_observability`（2）；CLI `frame_selector`（1）、`phase031_collections`（1）；前端新增 `debounce`（2）、`facets`（3）、`facets` store（2）、`previews` store（2）用例并扩展 `thumbnail` 用例。

独立审查修复：缩略图缓存纳入索引重建与 GC 递归清理，并以 `source_preview_sha256` 绑定完整预览摘要（陈旧/损坏时重新生成）；`facets.list` 在内容修复前先做会话/字段过滤校验；桌面 facets 缓存不会因旧 `inFlight` 请求吞掉新事件代际刷新；`Thumbnail` 退出观察后断开 observer；补充 `preview_thumbnail` 重建清理/摘要校验测试与前端 facets 竞态测试。

### 未验证项

沿用 0.3.0 口径：Windows 原生构建/运行、Arch 实机 makepkg/pacman、GitHub Actions 实跑、真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实跨主机/TLS 终止代理、发布版桌面二进制与原生 GUI 手工走查、完整版 release profile 工件重建均未验证；P2-2 `category` 词法索引未实现；P0-3b 读池/跨请求快照缓存未引入。未执行前不标记为已验证。

## 测试重构与结构治理复验（2026-12-26）

### 范围与基线

- 仅重构测试与 CI，不修改产品契约、库 schema 或 MCP 工具面（schema v23，工具面 21/13/15/21，应用版本保持 0.3.1）。
- 在 `0.3.1` 基线提交之上新建 `test/refactor-test-harness` 分支实施；新增内部 `crates/shiori-testkit` 作为 dev-dependency，不进入发布二进制或归档。
- 反馈循环：CI 同分支并发取消；PR 只跑 Linux/Windows `build`，`release`/`release-smoke`/`arch-package` 仅在 `main`/tag 运行；Rust 测试使用 `--no-fail-fast`；Linux/Windows 显式安装 ffmpeg/ffprobe/pdftotext/unzip 并设置 `SHIORI_REQUIRE_FFMPEG_TESTS=1`、`SHIORI_REQUIRE_EXTERNAL_TOOLS=1`。
- 公共支撑：`shiori-testkit` 提供 `CoreServer`（统一环境清理、启动就绪、停止/超时 kill 与日志尾部）、`TestWorkspace`（先停进程后删临时目录）、`wait_until`/`wait_job_terminal`/可缩放期限（`SHIORI_TEST_TIMEOUT_SCALE`）、`CliRunner`（清除 `SHIORI_*`、路径参数、输出与超时诊断）、统一工具探测/跳过/强制语义、`expect_api_error`、`parse_json_output`、`assert_path_eq`。

### 迁移与修复要点

| 项 | 行为要点 | 证据 |
|---|---|---|
| P0 生命周期 | 为 `phase4_1`/`phase4_3`/`phase5_1`/`phase5_2a`/`phase5_2b`/`phase5_3_support`/`preview_frame_selector` 的 Workspace 与 MCP `Fixture` 补 Drop 或接入 testkit，先停子进程再清理临时目录；`phase5_3_support`、`phase6_2a`/`phase6_2b` 与 MCP `common` 改用 testkit `CoreServer`/环境清理 | 迁移后 `phase6_2a` 5 项、`phase6_2b` 8 项、CLI `phase6_2` 12 项、MCP `http_transport` 12 项通过 |
| 外部工具 | 删除 6 个文件内重复的 `which`/`require_ffmpeg_or_skip`，统一走 testkit；`pdftotext`/`unzip` 分支用 `require_tool_or_skip` 输出跳过或强制失败；`/tmp` 硬编码改为 `TempDir` 下不存在路径 | 严格外部工具模式下全量测试 0 个 `SHIORI_TEST_SKIP` |
| 全量拆分 | 所有历史超大测试文件（28 个基线文件）拆为 `tests/<suite>/main.rs` + 主题模块 + `support.rs`，含 `analysis`/`hybrid_search`/`storage`/`content_stage3`/`phase4_1`/`phase4_2`/`phase4_3`/`phase5_1`/`phase5_2a`/`phase5_2b`/`phase5_3`/`phase6_1`/`phase6_3`/`phase7`/`ops`/`approvals`/`frame_modes`/`export_delivery`/`search`/`metadata_stage2`/`import_preview`、CLI `phase4_2`/`phase6_1`/`phase6_3`、MCP `content_tools`/`tools`、API `contract_examples`；`phase7_support` 与 `run_joint_workflow` 拆为 `workflow/` 阶段模块。保留 target 名与测试名主体；`phase6_2b/config.rs` 改用 `assert_path_eq`，墙钟断言可缩放 | 全量 `cargo test --workspace --locked --no-fail-fast` 通过；各 suite 目标测试通过 |
| 大文件预算 | 新增 `scripts/check-test-layout.mjs`（测试文件 1200 目标/1500 硬限、单测试函数 300/400、support 800/1000）与 `scripts/test-layout-baseline.json`；全部旧超限文件与 55 个超长测试函数已拆分，基线当前为 0 文件/0 函数；总数与总行数不设限，以后新增超限须先拆模块 | `node scripts/check-test-layout.mjs`：306 个测试文件、544 个函数、0 errors、103 条软目标警告；baseline 0/0 |
| Windows 反模式 | `search`/`import_preview` 运行中删除 `derived` 改为停止 Core 后删除并重启/重连；`/tmp` 改 `TempDir` 下不存在路径；公共 testkit 统一环境清理、路径等价断言与可缩放期限；本组全部 `core_bin`/`CoreProc`/`expect_api_error`/`parse_json`/`shiori_bin`/`which` 定义消除（仅少量带 runtime 参数的薄 wrapper 保留） | 严格外部工具全量测试 0 skip；`search`/`import_preview`/`phase6_2a`/`phase6_2b` 等目标测试通过 |
| 规则文档 | 新增 `docs/testing.md`，更新 `AGENTS.md`、`README.md`、`docs/IMPLEMENTATION.md`（v0.38）、契约文头实现计划引用与验收记录 | 检查项由 38 增至 39（新增 workspace member） |

### 自动验证结果

| 命令 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `cargo test --workspace --locked --no-fail-fast` | 663 项通过（`shiori-api` 31、`shiori-core` 430、`shiori-hub` 11、`shiori-cli` 61、`shiori-desktop` 50、`shiori-mcp` 73、`shiori-testkit` 7） |
| `SHIORI_REQUIRE_FFMPEG_TESTS=1 SHIORI_REQUIRE_EXTERNAL_TOOLS=1 cargo test --workspace --locked --no-fail-fast` | 663 项通过，日志中 0 个 `SHIORI_TEST_SKIP` |
| `node scripts/check-test-layout.mjs` | 通过（306 个测试文件、544 个测试函数、0 errors、103 warnings；基线 0 文件/0 函数） |
| `node scripts/check-versions.mjs --json` | 39 项通过 |
| 前端 `pnpm --dir apps/desktop test` / `build` | 179 项通过；构建通过（2026-12-26 复验） |
| 试点 suite 复跑 | `phase6_2a`/`phase6_2b`、CLI `phase6_2`、MCP `http_transport` 各额外重复 2 轮通过 |

### 未验证项

- GitHub Actions 上的 Linux/Windows `Build` 矩阵、PR 范围/并发取消/外部工具安装与 Windows 强制工具运行未在本次本地验证中实际触发，需推送主题分支后在 Actions 观察；Windows 原生、Arch 实机、真实外部模型、真实专用模型运行时、真实跨主机/TLS、发布版桌面二进制与原生 GUI 手工走查仍沿用此前未验证口径。
- 历史大文件与主要重复 helper 已全部迁移/拆分；后续新测试须按 `docs/testing.md` 放入模块，不允许新增超限基线项。

## 0.4.0 多库工作区与控制层验收记录（2026-12-30）

### 范围与基线

- 分支基线：`feat/0.4.0-workspaces`；应用版本 `0.4.0`；库 schema 保持 v23（无迁移）；MCP 工具表保持 21 个与档位 13/15/21（工作区模式固定只读 13 个）；Hub 状态 schema v2（`HUB_STATE_SCHEMA_VERSION = 2`）。
- 文档版本：设计书 v0.42、Core API v0.53、MCP v0.44、实现与交付计划 v0.40、验收记录 v0.34。
- 范围：W1 Hub 状态 v2/工作区控制层/CLI `workspace`；W2 MCP 工作区只读模式（13 只读工具、多库 `search_assets`、工作区资源 URI、独立 HTTP Bearer）；W3 桌面 Rust 多 Core 监督/Hub 与工作区命令/上传按库路由/偏好 v2/MCP HTTP 按 `(workspace_id, principal_id)` 键；W4 前端工作区/库/多 Core 控制台与按活动库上下文隔离；最终文档/版本与验收同步。
- 边界：Core API 方法/通道/DTO 与库 schema v23 不变；单库模式行为、输出、ready-file 与令牌语义不变；工作区控制层不是第二权威，库级 allowlist 不是安全 ACL。

### 实现要点

| 层 | 实现要点 | 代表性测试/证据 |
|---|---|---|
| Hub 控制层 | `hub.json` schema v2 新增 `workspaces`（`WorkspaceRecord`/`WorkspaceLibrary`）；v1 状态与备份迁移到 v2，旧版 Hub 拒绝 v2；工作区 CRUD 校验（ID/名称/成员/身份快照/默认库/租户隔离）、审计 `workspace.created/updated/deleted`、`library_remove` 返回 `conflict`/`workspace_reference`；`open_data_only_session` 仅本地 data 端点且不读 admin token；跨库聚合抽为 `SearchCursor`/`WorkspaceSearchScope`/`search_libraries`/`Hub::search_workspace_with_provider`/`Hub::search_workspace_data_only` | Hub 单元/集成 22 项（`workspace`/state v1↔v2/`open_data_only_session`/`search` 工作区游标与 provider）；CLI `workspace` suite 5 项 |
| CLI `workspace` | 顶层 `shiori workspace list|get|create|update|delete|status`；全局 `--hub-dir`/`--tenant`/`--json`；`create <ID> --libraries ...`（`--id` 亦可），`update/get/delete/status` 位置参数或 `--workspace`/`--id` 别名；`--libraries` 逗号/重复、`--default`、`--name`；校验错误退出码 `2`，Hub 操作失败退出码 `1`；既有 `shiori hub ...` 不变 | `crates/shiori-cli/tests/workspace/` 5 项（帮助/用法与校验、CRUD/状态/`library_remove` 保护、租户隔离、data-only 工作区检索/分页/覆盖） |
| MCP 工作区模式 | `--workspace`/`SHIORI_WORKSPACE` + `--hub-dir`/`SHIORI_HUB_DIR`，默认租户 `default`；与单库参数互斥且单库 `--hub-dir` 亦报配置错误（退出码 2）；固定 13 只读工具、写工具 `capability_required`/`workspace_read_only`；只读工具可选 `library`（除 `get_capabilities`），`search_assets` 可选 `libraries`；纯 data 自动只读会话（MCP 身份/adapter、进程内令牌缓存、不读 admin token、不用 `SHIORI_SESSION_TOKEN`），身份/范围/主体校验与 `library_mismatch`/`library_offline`/`data_only_unsupported`；本地 Core 按需启动且退出不停止；多库搜索复用 Hub 聚合（归属/`duplicate_sources`/`shared_version_id`/`coverage`/`index_generations`/游标）；限定资源 URI `shiori://library/<alias>/...` 与旧式 URI 默认库解析；`get_capabilities` 空输入返回 `mode=workspace`/工作区/逐库 `alias/library_id/name?/default/online/effective_tier/error?`/13 个 `visible_tools`；HTTP 独立进程级 Bearer（`SHIORI_MCP_HTTP_TOKEN` 或自动生成仅写 ready-file）；单库模式 21 工具与 ready-file/输出回归 | `crates/shiori-mcp/tests/workspace/` 13 项（配置冲突/离线仍启动、工具面与写拒绝、单库选择器与限定 URI、离线/身份/按需 Core/撤销重开、多库合并/去重/分页/归属与游标冲突、`get_capabilities`、HTTP 显式/自动令牌与 stdio 一致）；MCP 总 86 项 |
| 桌面 Rust | `core/supervisor.rs` 多 Core 监督（每库独立锁/状态）；`core_connect/start/stop/restart/list/status` 按库/runtime；`core_request`/`core_events`/上传命令带 `libraryId`（进度事件与取消代际按库隔离）；`workspace_*`/`hub_library_register/list/probe/remove`/`workspace_search`/`hub_libraries`/`desktop_info.hub_dir`；admin token 仅 Rust 内部；`mcp_http_start/status/stop/stop_principal/stop_workspace/list` 以 `(workspace_id, principal_id)` 键管理并启动 `shiori-mcp http --workspace ... --hub-dir ...`，移除 `mcp_http_stop_all`（仅退出停止）；偏好 v2（`AgentProfile.workspace_id`、`last_workspace`、`active_library_by_workspace`、`mcp_bin_override`，兼容 v1、不保存令牌）；`mcp_config_preview/install` 支持工作区唯一 `serverKey`（缺省 `shiori`，冲突不落盘） | 桌面 Rust 67 项（多 Core、Hub/工作区命令、上传按库、MCP HTTP workspace/principal、偏好 v1→v2 迁移、配置合并） |
| 桌面前端 | Welcome 工作区入口与工作区管理、主界面工作区/活动库切换器、`WorkspaceManager`/`WorkspaceSearchDialog`、设置“工作区与库”；删除 `LibraryHubTab`，跨库搜索移至工作区；按活动库上下文隔离缓存/事件/KeepAlive/导航/导入目标/集合/facets/预览与待办审批（审批按活动库路由、不跨库汇总）；连接守卫按库；Agent 连接向导工作区只读 stdio/HTTP 配置与唯一 server key，单库配置保留高级兼容 | 前端 198 项与 `pnpm build`（工作区上下文键/路由/导入目标/上传事件/审批目标/导航/集合与事件按库、偏好 v2、MCP 配置唯一 key） |
| 文档/版本 | 应用版本 0.4.0 同步 Cargo workspace/Cargo.lock/package.json/tauri.conf/PKGBUILD；设计书 v0.42/Core API v0.53/MCP v0.44/实现计划 v0.40/验收 v0.34 与 AGENTS/README/INSTALL/testing/03-full 同步 | `node scripts/check-versions.mjs --json` 39 项通过 |

### 自动验证结果

| 命令 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过（退出码 0） |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过（退出码 0，无警告失败） |
| `node scripts/check-test-layout.mjs` | 通过（321 个 Rust 测试文件、562 个测试函数、0 errors、103 条软目标警告；基线 0 文件/0 函数） |
| `node scripts/check-versions.mjs --json` | 通过（39 项检查，0 errors；应用 0.4.0，契约 v0.53/v0.44/v0.42/v0.40/v0.34，库 schema 23，工具面 21/13/15/21，Hub state v2 不参与版本脚本） |
| `cargo test --workspace --locked --no-fail-fast` | 709 项全部通过（`shiori-api` 31、`shiori-core` 430、`shiori-cli` 66、`shiori-desktop` 67、`shiori-hub` 22、`shiori-mcp` 86、`shiori-testkit` 7） |
| `SHIORI_REQUIRE_FFMPEG_TESTS=1 SHIORI_REQUIRE_EXTERNAL_TOOLS=1 cargo test --workspace --locked --no-fail-fast` | 709 项全部通过，日志 0 个 `SHIORI_TEST_SKIP`（严格外部工具模式） |
| `pnpm --dir apps/desktop test` | 198 项通过（0 failed / 0 skipped） |
| `pnpm --dir apps/desktop build` | 通过（`vue-tsc --noEmit` + Vite 构建；仅有 chunk 大小与 `INEFFECTIVE_DYNAMIC_IMPORT` 非阻塞构建警告） |
| `cargo test -p shiori-desktop --locked` | 67 项通过（其余 0 项文档测试） |
| `pnpm --dir apps/desktop tauri build --debug --no-bundle` | 通过，构建 `target/debug/shiori-desktop`（debug，无 bundle；release profile 工件未重建） |

### 覆盖与回归说明

- 单库兼容：MCP 既有 21 工具/13/15/21 档位、stdio/HTTP、ready-file 与单库输出回归由 MCP 全量 86 项覆盖；CLI 既有 `hub` 与其他命令回归在 CLI 66 项中通过。
- Hub 状态迁移：v1 主状态加载迁移、v1 备份恢复迁移、v2 workspace 备份恢复与未来 schema 拒绝由 Hub 22 项覆盖；旧版 Hub 拒绝 v2 以 schema 上限实现（`schema_version > 1` 返回 unsupported）。
- 工作区只读与选择器：13 只读工具、写工具拒绝、`library`/`libraries` 解析剥离、单库模式匹配校验、多库聚合/游标冲突、导出目标不重叠、限定/未限定资源 URI、HTTP 显式与自动令牌由 13 项 MCP workspace suite 覆盖。
- 桌面多库：多 Core 独立锁/启停不停止其他 Core/MCP、Hub 注册与工作区命令、上传按库路由与取消代际、偏好 v1→v2、MCP HTTP `(workspace_id, principal_id)` 键、工作区唯一 server key 由桌面 Rust 67 项与前端 198 项覆盖。
- 已知限制：0.4.0 工作区 MCP 与桌面控制台默认使用 Hub 默认租户 `default`（其他租户经 CLI `--tenant` 管理）；工作区 MCP 仅支持本地 data 端点，仅 TCP 注册/描述符库返回 `data_only_unsupported` 且不自动启动；桌面多库同时使用需各库独立运行时目录；无跨库待办汇总（待办按活动库路由）；无 Vue 组件挂载与浏览器 E2E 测试。

### 未验证项

- Windows 原生构建/运行、Arch 实机 makepkg/pacman 安装、GitHub Actions 实跑未在本地执行。
- 真实原生 GUI 手工点击走查未执行（仅有前端单元测试与构建、Tauri debug 构建）；无 Vue 组件挂载/E2E 测试。
- 完整版/0.4.0 release profile 发布工件未重建（本次仅 `tauri build --debug --no-bundle`，未生成发布归档/安装包）。
- 工作区 MCP 远程 TCP 不支持/不自动启动；桌面跨主机部署、真实 TLS 终止代理与 SSH 隧道未验证。
- 真实外部模型质量/计费、真实专用 3D/Spine/Live2D 运行时加载、真实多进程桌面 UI 手工走查沿用未验证口径。
- 以上未验证项不得标记为已验证；本地 Linux 自动结果不代表未执行平台。


## 导入增强：多格式/多文件包与条目移除（2026-12-31）

**范围**：应用版本 0.4.0，库 schema 保持 v23，MCP 工具面保持 21/13/15/21；设计书 v0.43、Core API v0.54、MCP v0.45、实现计划 v0.41。

- **Core 导入**：静态图由 PNG 扩展为 PNG/JPEG/PSD（`image`/`psd` 解码，PSD 仅解码合成图像并暴露真实 MIME/技术事实）；新增 `.tpsheet`（TexturePacker Godot 图集 `FrameSequence`，支持 `region`/`margin` 与 `animations` 序列）与 `pmx`（模型包识别与头部报告，`parse/preview=false`）；静态图解码保持 64 MiB，非静态图导入/包读取与单文件上传上限 512 MiB，单会话 256 文件且总大小 512 MiB，单包文件数 256；`source_files` 导出对 JPEG/PSD 走包导出保留文件名与实际 MIME。
- **桌面导入**：上传前扫描改为多格式（图片/视频/音频/模型/图集/文档/任意显式文件），跳过 `_provenance.json`、`_meta/`、`_manifest.json`、README；模型目录（Live2D/Spine/3D）与 `.atlas`/`.tpsheet` 引用贴图自动归为一个素材包，保留包内相对路径上传，并按包原子分批；独立上传上限为 100 个 manifest 条目/256 个文件/512 MiB（桌面一次选择 25000 文件/8 GiB）；非帧条目向导省略 `frame_structure` 并由 Core 解析器处理；向导步骤 0/1/2 均支持单独移除任意条目（从本次待提交清单与对应上传批次中排除并重新生成草稿计划），不再需要因少数误选放弃整批。
- **验证**（2026-12-31 本地 Linux）：
  - `cargo test --workspace --offline --locked --no-fail-fast`：714 项通过、0 失败、0 跳过；其中桌面 Rust 69 项（含上传扫描/模型与图集打包/包原子分批/上限与真实 Core 往返测试）。
  - 新增回归：Core `decodes_jpeg_and_psd_still_images_with_real_mime`、`parses_tpsheet_frames_margins_and_animations`、MIME/资产类别断言；CLI `cli_import_psd_tpsheet_and_live2d_package_e2e`（真实 Core 导入 PSD/tpsheet/Live2D 文件包并核对 profile/asset_class）；桌面 `folder_scan_skips_provenance_and_groups_model_and_atlas_packages`、`package_partition_keeps_package_files_in_one_batch`；前端 `groupUploadAssets`/多格式选择/非帧 manifest 断言。
  - `pnpm --dir apps/desktop test`：199 项通过；`pnpm --dir apps/desktop build` 通过。
  - `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`node scripts/check-test-layout.mjs`（321 文件/563 测试函数/0 errors）、`node scripts/check-versions.mjs --json`（39 项，ok）通过。
- **未验证/限制**：未对 `MyAssets` 全量 21,100 个文件/约 7.06 GiB 执行完整上传导入与桌面 GUI 手工点击走查；未验证 Windows 原生/Arch 实机/GitHub Actions；PMX 仅包识别无 3D 解析预览，Spine 二进制 `.skel` 仅识别，`fx/.x/.fxsub/.emd` 作为包附件保存，PSD 图层与透明通道外信息不暴露；以上与历史未验证项继续保留。

## 发布检查

在仓库根目录运行现有构建命令。Linux 与 Windows 分别执行，记录 runner、工具链版本、实际执行的测试数和失败项。

```bash
pnpm --dir apps/desktop install --frozen-lockfile
node scripts/check-versions.mjs --json
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p shiori-desktop --locked
pnpm --dir apps/desktop tauri build --debug --no-bundle
node scripts/package-release.mjs --verify <归档或含唯一归档的目录> --json
node scripts/release-smoke.mjs --bin-dir <解压目录> --platform linux --output smoke-linux-x64.json
```

2026-12-20 本地 Linux 验收已执行上述构建/测试/版本检查与 Linux 归档校验冒烟，结果见[阶段 3.2 实测验收记录](#阶段-32-实测验收记录)、[阶段 3.3 实测验收记录](#阶段-33-实测验收记录)；Windows 原生与 Arch 容器待 CI/实机补全。

2026-12-24 完整版本地 Linux 自动验收已执行上述测试/版本检查与阶段 7 联合流程（阶段 7 签收时 `cargo test --workspace --locked` 608 项、前端 157 项与构建、桌面 Rust 48 项、`check-versions` 38 项、`fmt`/`clippy`、`phase7` 5 项），结果见[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)与[0.3.0 完整版复验记录](#030-完整版复验记录2026-12-24)（0.3.0 复验 610 项、Tauri debug 构建、Linux debug 工件打包校验与首搜冒烟通过）；完整版 release profile 发布工件尚未重建，Windows/Arch/CI 实跑与发布工件核对待发布时补全。

在 Arch 或 CachyOS 的构建环境执行 `pnpm --dir apps/desktop package:arch`。在干净环境安装实际发布包，连接独立 Core，重做选材、授权和恢复流程。按交付点的能力范围归档以下记录。

- [ ] 发布版本、源码提交、契约和库格式版本可对应到同一组发布构建产物；`RELEASE.json` 与 `SHA256SUMS` 中的版本、Tauri 依赖版本与工具面 21 个（档位 13/15/21）一致。（0.3.0 本地 Linux debug 归档的 `RELEASE.json`/`SHA256SUMS` 校验与冒烟通过；完整版 release profile 工件尚未重建，Windows 原生/Arch/CI 工件待发布时生成与复验）
- [x] 本次新增的测试确实执行过，原有交付点的样本可重放，已修复问题有回归用例。（2026-12-20 Linux：307 项 workspace + 87 项前端 + 8 项桌面 Rust + 4 个端到端脚本；2026-12-24 完整版本地：阶段 7 签收 608 项、0.3.0 复验 610 项 workspace + 157 项前端 + 48 项桌面 Rust + 阶段 7 联合流程；Windows 原生 runner 待 CI）
- [x] 设计覆盖表中的当期条目均附结果。完整版包含全部条目和各格式族独立复验记录。（阶段 3.2/3.3 与 2026-12-24 完整版 4.1–7 本地自动证据及格式族记录已补入并逐行对应；0.3.0 复验补充 4.3/5.1/5.2/5.3/6.2/7 回归证据；未验证外部条件见表与阶段 7 记录，Windows 原生/Arch/CI、真实模型/部署与 release 工件仍待验证）
- [x] 从前一交付点到本次发布的升级方法已经验证，迁移失败后能从备份恢复。（阶段 7 覆盖 v4/v14→v23 迁移前备份、单事务失败回滚/重试、`library.json` 与 `schema_migrations` 超前退出码 4（0.3.0 复验补充数据库超前路径）；备份恢复流程由 `ops.rs`/阶段 7 恢复用例覆盖；未单独用 v4/v14 迁移备份执行 restore，Windows/Arch 实机升级待复验）
- [ ] 安装与使用说明包含启动 Core、授予 AI 会话、首次选材和查看失败任务的实际操作。（`packaging/release/INSTALL.md` 已覆盖启动 Core/自动只读会话与提权/导入/检索/任务诊断与桌面启动 Core；干净环境完整人工走查、桌面失败任务 UI 与 Windows/Arch 实机待发布复验）

每条记录可按下表填写。临时库、截图和原始运行日志放在 `.scratch/` 下，长期报告使用脱敏数据和可重建样本。

| 设计条目或任务 | 发布版本与平台 | 输入样本与配置 | 复现命令或操作 | 预期与实测 | 结果与证据位置 |
|---|---|---|---|---|---|
| §5.5 导出、另存与交付记录 | 0.1.0 / Linux 本地（CachyOS） | 合成样本 A 等（`.scratch/final-acceptance/e2e-run/`）；临时输出根与库目录 | `delivery_e2e.py`：受控导出 8 文件清单、另存 8 帧新资产、审批与过期、备份恢复新库 | 预期原子发布/清单一致、派生清空可重建、旧会话需重签；实测通过（Windows/Arch 未复验） | `.scratch/final-acceptance/delivery_e2e.out` |

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.35 | 2026-12-31 | 导入增强验收（应用版本 0.4.0，库 schema v23，MCP 工具面 21/13/15/21；设计书 v0.43、Core API v0.54、MCP v0.45、实现计划 v0.41）：新增[导入增强：多格式/多文件包与条目移除（2026-12-31）](#导入增强多格式多文件包与条目移除2026-12-31)，记录 JPEG/PSD 静态图、`tpsheet` 图集、`pmx` 识别、512 MiB/256 包与上传上限、桌面多格式扫描/自动打包/保留相对路径/按包分批与任意条目移除，及本地自动验证（workspace 714 项、前端 199 项与构建、桌面 Rust 69 项、fmt/clippy/布局/版本检查）；未验证全量 MyAssets 导入、Windows/Arch/CI 与 GUI 走查如实保留。 |
| v0.34 | 2026-12-30 | 0.4.0 多库工作区与控制层验收（应用版本 0.4.0，库 schema v23，Hub state schema v2，MCP 工具面 21/13/15/21、工作区只读 13；设计书 v0.42、Core API v0.53、MCP v0.44、实现计划 v0.40）：新增[0.4.0 多库工作区与控制层验收记录](#040-多库工作区与控制层验收记录2026-12-30)，记录 Hub state v1→v2/工作区 CRUD/CLI `workspace`、MCP 工作区配置/13 只读工具/写拒绝/纯 data 会话/多库聚合/资源 URI/独立 HTTP Bearer、桌面多 Core 监督/工作区控制台/偏好 v2/MCP HTTP 键、前端按库上下文隔离与工作区控制台；本地 Linux 验证 workspace 709 项（api 31、core 430、cli 66、desktop 67、hub 22、mcp 86、testkit 7）、严格外部工具 709 项 0 跳过、前端 198 项与构建、桌面 Rust 67 项、Tauri debug 构建、版本检查 39 项、布局 321 文件/562 函数/0 errors；未验证项与已知限制如实保留。 |
| v0.33 | 2026-12-26 | 测试稳定性与结构治理复验（不改产品契约/schema，应用版本 0.3.1）：CI 并发取消/PR 范围/`--no-fail-fast`/外部工具强制与布局检查；新增 `crates/shiori-testkit` 与 `docs/testing.md`；修复 P0 Workspace/Fixture 生命周期、统一外部工具探测并迁移试点；全量拆分 28 个历史超大测试文件与 55 个超长测试函数（`phase7` 联合工作流拆阶段模块），新增 `docs/testing.md` 与布局检查预算（基线清零）；workspace 663 项严格外部工具模式下全部通过且 0 跳过（新增 testkit 7 项），`fmt`/`clippy`/版本检查 39 项/布局检查通过；Windows Actions 实跑等待验证。 |
| v0.32 | 2026-12-26 | 0.3.1 优化迭代验收（应用版本 0.3.1，库 schema 保持 v23，MCP 工具面保持 21/13/15/21，设计书 v0.40、Core API v0.51、MCP v0.42、实现计划 v0.37）：新增[0.3.1 优化迭代验收记录](#031-优化迭代验收记录2026-12-26)，覆盖 P0-1 MCP `_meta` 兼容、P0-2 worker 空闲轮询降频与集合 SQL 对账、P0-3a 快照批量读取/轻量 facets、P1-1 中文停用词分隔、P1-2a 桌面 facets/事件去抖/缩略图懒加载与预览读取、P1-2b `max_size` 缩略图与缓存、P1-3 工具描述与可操作补丁提示、P1-4 `category` 过滤/显式 facet、P1-5 集合结果 `name`（方案 B 不新增 MCP 工具）、P1-6 内联预览计数与 instructions/资源说明、P2-1 `frame_selector = representative`、P2-3 `resources/list` 静态空列表同步；记录 P2-2 `category` 词法索引（schema v24/快照 v3）延后与 P0-3b 读池/跨请求快照缓存暂不引入；性能 before/after（空闲 worker CPU 67.19%→0.4–1.2%、search 95.38ms→5.1–10.2ms、facets 95.75ms→4.6–5.1ms、8 张 previews.read 117.60ms→40.7–41.0ms，脚本 `.scratch/perf/bench.py`）与独立 P0-3a 测量口径；全量 workspace 656 项（`shiori-api` 31、`shiori-core` 430、`shiori-cli` 61、`shiori-desktop` 50、`shiori-hub` 11、`shiori-mcp` 73）、前端 179 项与构建、`fmt`/`clippy`、版本检查 38 项通过；未验证项沿用。 |
| v0.31 | 2026-12-26 | 代码结构重构复验：不改功能，拆分 `shiori-api/src/methods.rs`、`shiori-cli/src/main.rs`、`shiori-mcp` 的 `tools.rs`/`schema.rs`、`shiori-core` 的 11 个命令族单文件与桌面端 `core/types.ts`、Tauri `lib.rs`，并把 `shiori-core/src` 与桌面 `components/`、`core/` 的平铺模块按领域归组；删除 4 个无引用的桌面前端文件；记录旧路径到现行位置的对照、测试与脚本的路径调整及验证计数（workspace 619 项、前端 169 项、桌面 Rust 50 项、版本检查 38 项）。 |
| v0.30 | 2026-12-25 | 素材库缩略图与详情弹窗改版：`previews.read` 清单用于裁剪联络表/帧条缩略图有效区域（排除尾部空列与外围空白、中性底色、网格 `sm:2/lg:3/2xl:4` 列）；素材详情由右侧/底部面板改为居中 modal，并重写为展示与资产数据优先布局：左侧 `AssetMediaStage` 大舞台支持多帧序列播放/暂停/逐帧/进度/序列与底色切换及帧缩略图跳转，右侧展示标题摘要标签、资产数据（尺寸/帧结构/网格/播放/透明/源文件/位置/版本/修订/时间）、播放序列与帧明细，`元数据与编辑`/`机器建议`/`修订历史`/`操作与交付` 改为次级标签页；`PlaybackStage` 支持 `bare`/大尺寸上限与 `frame` 单帧清单；新增 `core/thumbnail.test.ts` 4 项、`core/assetFacts.test.ts` 5 项并扩展 `playbackStage` 用例；前端 171 项与构建通过，Firefox 无头截图与临时 Core + Vite dev bridge 实测裁剪、网格播放与帧跳转、静态图详情；应用版本/Core/契约/MCP/schema 不变。 |
| v0.29 | 2026-12-25 | 自动检测与自动预演优化：`assets.frame_structure.detect` 改为 Alpha/不透明背景亮度前景投影与单元格一致性规则网格检测（整图行列均分、`origin/gap` 为 0、单元格向下取整，不生成偏移/间隙候选；支持不透明黑底，全分辨率位图判定空槽）；桌面规则网格编辑仅需列/行/顺序并自动计算单元格与余量，手动页签移除暂停改为 350ms 防抖自动刷新草稿预览；新增 Core 不透明网格检测测试并更新既有检测断言；workspace 619 项、前端 162 项与构建、`fmt`/`clippy`、`check-versions` 38 项通过；本地 150 张人工录入特效素材参考集对照旧算法 6/66 网格命中提升为 65/66，单图误报 2/84（参考集仅存 `.scratch/` 不提交）；文档同步 Core API v0.50、MCP v0.41、设计书 v0.39、实现与交付计划 v0.36。 |
| v0.28 | 2026-12-25 | 导入大图、手动网格、逐条目预演与性能修复：源 PNG 像素预算提高至 67,108,864，单帧预览画布 8,256/67,633,152，错误 details 带源图尺寸；`assets.import.plan` 草稿预览超预算自动选列或跳过并记 `draft_preview_skipped`；规则网格手动微调简化为列/行/顺序 + 自动计算单元格/余量，高级参数折叠，自动模式随原点/间隙/行列即时重算并同步序列槽位键；手动页签暂停自动预演、显式刷新；`preview_options.render_previews` 支持跳过草稿预览渲染，桌面改为逐条目独立计划/缓存，非当前条目按需无预览校验，提交前按批次生成无预览草稿并提交批次任务；Core 预览整行/整图快速路径、`Arc` 像素共享、内容哈希 LRU 解码缓存与开发依赖优化；Core `media` 单元与 `import_preview` 集成测试、前端 162 项与构建、workspace 617 项、`fmt`/`clippy`、真实 6144×6144 与 3000×2048 纹理检测/预演及耗时验证通过；文档同步 Core API v0.49、MCP v0.40、设计书 v0.38、验收记录 v0.28。 |
| v0.27 | 2026-12-24 | 0.3.0 完整版复验：4 个独立审查子代理核对阶段 4.1–7 并修复缺陷（4.3 候选隐藏/已清除优先级与契约一致、标签/集合成员变化不改变访问范围回归；5.1 ragged CSV 预览内存界限与 Spine 多页缺页样本；5.2 试听缓存结构/摘要校验与损坏重建、清理 5.2B 限制文案；5.3 真实 MOC3 公共头校验与二进制模型贴图 fallback 一致；6.2 failover 目录不可见严格拒绝并补在线旧库不可见目录回归；7 数据库 `schema_migrations` 超前退出码 4 测试）；应用版本升级至 0.3.0，同步 Core API v0.46、MCP v0.37、设计书 v0.36、实现计划 v0.35、验收记录 v0.27；全量 workspace 610 项（`phase4_3` 19、`phase5_1` 12、`phase7` 5）、前端 157 项与构建、桌面 Rust 48 项、Tauri debug 构建、`check-versions` 38 项、debug 工件 `shiori-0.3.0-linux-x64.tar.gz` 打包校验与 stdio/HTTP 首搜冒烟通过；修正发布检查表为 release profile 工件未重建、记录阶段 7 联合流程 API 级替代口径与各未验证项。 |
| v0.26 | 2026-12-24 | 阶段 7 联合验收与完整版签收：新增[阶段 7 联合验收记录](#阶段-7-联合验收记录2026-12-24)（`crates/shiori-core/tests/phase7.rs` 5 项：MVP schema v4 与 v1 schema v14 样本库升级到 v23、迁移前备份/单事务/失败回滚/重试/未来 schema 退出码 4、旧任务与旧资产复跑、新表/权利种子/访问控制/候选集/相似检索/内容/帧合并/转移/备份；`joint_workflow_fresh_environment` 与 `joint_workflow_upgraded_v14_environment` 对 handbook 7 三步的逐项映射：双库+真实 Hub+两租户、rights/ACL、AI 检索/`find_similar`/候选集/时间媒体/转写/试听、人类确认/改帧结构/冲突合并、模型/Spine/glTF 选定、Hub 跨库移动中断恢复、frames/timed_frames/source_files 导出与清单哈希、并行租户隔离、模型切换/回滚、Core kill/restart 任务恢复、`events.watch` 断线重连/epoch/审计、备份恢复到新路径/历史帧与媒体重定位/旧会话撤销、Hub failover；当前计数 workspace 608（`shiori-api` 31、`shiori-core` 395 含 `phase7` 5、`shiori-hub` 11、`shiori-cli` 59、`shiori-desktop` 48、`shiori-mcp` 64）、前端 157、桌面 Rust 48、版本检查 38；FFmpeg n9.1 实跑与空 PATH 跳过路径手动验证）；重建“设计覆盖表”覆盖 §1–§17（新增 §9–§16 逐节行、引用测试名/契约章节/阶段记录/实测结果），新增“未验证外部条件”表单独列明状态；更新 MCP 能力矩阵说明为最终 21 工具/档位 13/15/21 及 5.2/5.3/6.x/7 对既有工具扩展与合并入口位置；更新文头为 v0.26（依据设计书 v0.35、实现计划 v0.34）与发布检查；同步阶段 6.x 记录的后续/未验证表述。 |
| v0.25 | 2026-12-24 | 阶段 6.3 实测验收记录（2026-12-24）：实时协作与冲突处理适配与验收。覆盖 `events.watch` 长轮询/立即返回/超时/唤醒/隐藏事件推进/`stream_epoch`/`gap`/actor 与元数据差异、`assets.merge_metadata` 三方合并（local/current/manual、人工值校验、字段策略与人工值保护、`dry_run`、幂等、决定/审计/事件、ACL 过滤）、`assets.merge_frame_structure` 历史基线/`stale_version`/规范化差异/不可变新版本/幂等/决定记录、`admin.conflict_decisions.list` 分页过滤、schema v23 迁移/备份校验/恢复递增事件流代次；CLI 新增 `events watch`、`asset merge-metadata`（`needs_resolution` 退出码 0）、`asset merge-frame-structure`、`conflict-decisions list`；桌面白名单/薄包装同步 4 个方法，`stores/events.ts` 改为 `events.watch` 长轮询并按 seq 去重/epoch 重置，`MetadataEditor.vue` 新增元数据冲突合并面板（帧结构合并仅 CLI/API，如实标注无 UI）；Core `phase6_3` 5 项、CLI `phase6_3` 5 项、前端 157 项与构建、桌面 Rust 48 项、workspace 599 项、版本检查 38 项、`fmt`/`clippy` 通过；MCP 保持 21/13/15/21 并回归通过；文档同步设计书 v0.35、实现计划 v0.33、Core API v0.44、MCP v0.35；未验证项（真实多进程桌面 UI 手工走查、Windows/Arch/CI、真实外部模型、release profile 工件、阶段 7）如实标注。 |
| v0.24 | 2026-12-24 | 阶段 6.2 实测验收记录（2026-12-24）：合并 6.2A 远程部署/多租户/主机接管与 6.2B 独立只读检索服务适配与验收。覆盖租户归属/`admin.tenant.ensure`/配额/跨租户隔离/全局重复拒绝；环回 TCP 与匿名 `session.open` 禁止、admin 委托会话、连接/空闲/排空关闭与非环回显式开关；`library failover` 写权严格证明（`write_ownership_unverified`/`old_core_still_online`）、令牌文件绝对化、data 实例校验、单租户恢复隔离与 `transfer` 配额/缺失大小重算；独立 `shiori-search` 快照 schema v2/字段掩码/总时限/指纹缓存/优雅关闭、`admin.search_service.get/set/sync`、检索一致性与作用域/版本/截断/复核/降级、恶意假服务与自动同步/损坏/并发；CLI 新增 `search-service get/set/sync` 并补 `core start/restart/upgrade` 帮助/监听输出与 `--json` 稳定输出；桌面新增 `admin.tenant.ensure`/`admin.search_service.*` 白名单/薄包装与设置“系统与诊断”只读搜索服务状态卡片（前端 145 项与构建通过）；`shiori-search` 纳入发布归档/Arch/安装/冒烟并经 debug 工件打包校验与冒烟；Core `phase6_2a` 5 项、`phase6_2b` 8 项与 `search_service` 单元 11 项、Hub 11 项、CLI `phase6_2` 12 项、workspace 588 项、桌面 Rust 48 项、版本检查 38 项、`fmt`/`clippy` 通过；MCP 保持 21/13/15/21 并回归通过；未验证项（TLS 代理/真实跨主机/Windows/Arch/CI/真实外部模型、release profile 工件、6.3/7）如实标注。 |
| v0.23 | 2026-12-24 | 阶段 6.1 实测验收记录（2026-12-24）：多库注册/探测/离线覆盖、跨库检索 RRF/内容指纹去重（含 `size_bytes` 修复）/共享版本/分页与索引代次冲突、路由读取 `asset/preview/content(read/inspect)`、transfer plan/commit/三种 `--stop-after` 中断/resume/幂等/包篡改校验失败/按回执重建（`exported_at` 修复）/placement 冲突与覆盖/`source_changed`/源回收站恢复/两端与 hub 审计；Core `phase6_1` 5 项、Hub 单元 4 项、CLI `phase6_1` 4 项、桌面 Rust 48 项（新增 2 项）、前端 142 项（新增 4 项）与构建、workspace 535 项、版本检查 38 项、`fmt`/`clippy` 通过；桌面新增只读“素材库 > 多库”视图（已注册库在线/离线/身份/schema 与跨库检索来源库/重复来源/覆盖说明，无库注册或跨库移动 UI）；MCP 保持 21/13/15/21（单库绑定，不新增多库工具）并回归通过；CLI 新增 `hub content inspect`；文档同步设计书 v0.29、实现计划 v0.29、Core API v0.39、MCP v0.32（无 MCP 变更不增版）；未验证项（不同模型空间仅验证 RRF/说明、Windows/Arch/CI、跨库移动 UI 与真实多库桌面手工走查、6.2/6.3/7）如实标注。 |
| v0.22 | 2026-12-24 | 阶段 5.3 实测验收记录：模型与骨骼动画适配与验收（schema v21、Core API v0.38、MCP v0.31、设计书 v0.28、实现计划 v0.28）；MCP 工具面保持 21/13/15/21 并扩展 `get_previews` 模型模式、`inspect_content` 模型摘要/`kind=model`/`selector`、`search_assets` 六个模型过滤字段与模型 `content_locations` 文本、`list_facets` 显式模型 facet；CLI `preview model`、`content preview --kind model`/`--selector`、`content inspect/units` 模型输出、`search --filters` 模型字段与源包导出复验；桌面白名单/薄包装同步 `previews.model`；格式/解析器/渲染器表（glTF/GLB、OBJ/MTL、Spine 3.8/4.x、Live2D model3、独立二进制包报告与 `shiori-texture-thumb` 降级）、合成样本导入/检索/预览/换版/历史/导出复验、禁用渲染器/渲染失败/坏几何/缺件/二进制包降级证据；Core `phase5_3` 21 项、CLI `phase5_3` 2 项、MCP `phase5_3` 3 项、workspace 520 项、前端 137 项与构建、桌面 Rust 46 项、版本检查 37 项、fmt/clippy 通过；未验证项（专用运行时加载、模型视觉向量、真实外部模型、Windows/Arch/CI、模型 UI）如实标注；同步设计书 v0.28、实现计划 v0.28、Core API v0.38、MCP v0.31。 |
| v0.21 | 2026-12-24 | 阶段 5.2 实测验收记录：时间媒体与采样交付/检索/字幕/转写/试听全链路（schema v20、Core API v0.36、MCP v0.30、设计书 v0.26、实现计划 v0.27）；MCP 工具面保持 21/13/15/21 并扩展 `inspect_content` 试听/时间线、`get_previews` 定时预览、`export_assets` `timed_frames`、`find_similar` 时间参考、`search_assets` 时间定位与 `get_job` `media_index`；CLI `content audition`/`preview timed`/`media index submit`/`transcription` 与 timed 导出另存透传，桌面白名单/薄包装同步；合成火花视频 [3.200,3.700)@24Hz 12 帧预览/导出/另存（24fps 500ms/12fps 1000ms）、侧载字幕/转写/OCR/相似/时间检索、媒体索引检查点/取消/重启恢复与工具缺失/纯音频/静音/VFR/转写失败降级证据；Core `phase5_2a` 13 项、`phase5_2b` 13 项、CLI `phase5_2` 2 项、MCP `phase5_2` 3 项、workspace 494 项、前端 136 项与构建、桌面 Rust 46 项、版本检查 37 项、fmt/clippy 通过；条件 FFmpeg 跳过策略与未验证项（真实内嵌字幕/旋转/SAR/VFR 容器、真实外部模型、Windows/Arch/CI、时间媒体 UI）如实标注；同步设计书 v0.26、实现计划 v0.27、Core API v0.36、MCP v0.30。 |
| v0.20 | 2026-12-23 | 阶段 5.1 实测验收记录：格式适配与内容定位（schema v18、Core API v0.34、MCP v0.27、设计书 v0.23、实现计划 v0.25）；MCP 工具面 20→21（新增只读 `inspect_content`，搜索格式过滤/`content_locations` 与 facet 格式字段，档位 13/15/21，双传输一致）、CLI `content formats/inspect/units/read-unit/preview` 与非 PNG 导入、桌面白名单/薄包装同步；格式能力矩阵（19 格式/7 类别、支持版本/解析器/本机工具 `pdftotext 26.12.0` 与 `unzip 6.00`）、各格式族正常/缺件/换版/损坏/工具缺失证据、Core `phase5_1` 11 项、CLI `phase5_1` 2 项、MCP `phase5_1` 3 项、workspace 453 项、前端 135 项与构建、桌面 Rust 46 项、版本检查 37 项、fmt/clippy 通过；MCP 能力矩阵新增 `inspect_content` 行与 21/13/15/21；同步设计书 v0.23、实现计划 v0.25、Core API v0.34、MCP v0.27；未验证项沿用并说明未新增格式 UI 与未单独构造的损坏样本。 |
| v0.19 | 2026-12-23 | 阶段 4.3 实测验收记录：权利事实与独立读取访问控制能力、MCP 工具面 19→20（新增 `get_rights` 与搜索/facet 权利过滤、档位 12/14/20、双传输一致）、CLI `rights get/revise/backfill/revert` 与 `access-rule list/get/set/delete`、桌面白名单/薄包装同步；Core `phase4_3` 10 项、CLI `phase4_3` 2 项、MCP `phase4_3` 3 项、workspace 425 项、前端 134 项与构建、桌面 Rust 46 项、版本检查 37 项、fmt/clippy 通过；MCP 能力矩阵新增 `get_rights` 行与 20/12/14/20；同步设计书 v0.22、实现计划 v0.24、Core API v0.33、MCP v0.25；库 schema v17；未验证项沿用并说明未新增权利/访问 UI。 |
| v0.18 | 2026-12-23 | 阶段 4.2 实测验收记录：Core `phase4_2` 18 项、Core `ops` 备份 v16 校验 1 项与 CLI `phase4_2` 4 项（提供方部署局部性/能力矩阵、切换预演/提交/激活/回滚、两代覆盖/费用、取消批次、冻结样本比较与错误路径）；新增/扩展 CLI `provider set`、`analysis capabilities`、`analysis switch`、`analysis index` 命令；workspace 410 项、版本检查 37 项、fmt/clippy 通过；MCP 工具面保持 19/11/13/19，桌面端新方法桥接未改；同步设计书 v0.21、实现计划 v0.23、Core API v0.32；库 schema v16；未验证项沿用。 |
| v0.17 | 2026-12-23 | 阶段 4.1 实测验收记录：新增阶段 4.1 Core/CLI/MCP 测试证据（Core `phase4_1` 15 项、CLI `phase4_1` 3 项、MCP `phase4_1` 3 项，全部 workspace 387 项、前端 133 项与构建、桌面 Rust 46 项、版本检查 37 项、fmt/clippy）、MCP 能力矩阵新增 4 个只读工具与档位 11/13/19、候选引用模式与桌面白名单同步说明、待验证项；同步设计书 v0.20、实现计划 v0.22、Core API v0.31、MCP v0.23；库 schema v15。 |
| v0.16 | 2026-12-22 | 只读直接导出验收：`export_assets`/`assets.export` 归为只读能力并直接指定库外绝对目标目录，移除输出根登记/授权/会话输出范围及输出根审批动作，桌面移除输出根管理与导出目录授权；更新 MCP 档位工具数为 7/9/15、能力矩阵、设计覆盖引用与 0.2.0 验收记录（版本检查 37 项、前端 132 项、workspace 364 项、桌面 Rust 46 项）；同步设计书 v0.19、实现计划 v0.21、Core API v0.30、MCP v0.22；库 schema 仍为 v14。 |
| v0.15 | 2026-12-22 | 补充 MCP 库目录优先启动（`SHIORI_LIBRARY_DIR`/`--library` 自动启动/复用 Core、库身份核对、资源读取拒绝、固定 token 跨库、缓存仅在核验后写入、自定义运行时覆盖，以及桌面 stdio 配置按需附带 `SHIORI_RUNTIME_DIR`）的范围、测试结果与复核后修复；自动验证更新为版本检查 37 项、前端 136 项与构建、workspace 365 项、桌面 Rust 46 项、fmt/clippy、Tauri debug 构建；同步设计书 v0.18、实现计划 v0.20、Core API v0.29、MCP v0.21；库 schema 仍为 v14。 |
| v0.14 | 2026-12-22 | 增加 0.2.0 桌面体验迭代本地 Linux 验收记录：范围（含桌面托管回环 HTTP MCP 连接）、自动验证结果（版本检查 37 项、前端 135 项与构建、workspace 356 项、桌面 Rust 46 项、fmt/clippy、Tauri debug 构建）以及临时库 + 开发联调桥的欢迎页/五视图/审批/布局走查（900/1280/1600 宽度）与未验证项；同步设计书 v0.17、实现计划 v0.19、Core API v0.28、MCP v0.20；库 schema 仍为 v14。 |
| v0.13 | 2026-12-21 | 增加 0.1.1 迭代本地复验记录：自助只读会话/无限制有效期、MCP 无令牌自动会话与 HTTP 自动令牌、CLI 无限期文本、桌面会话与响应式布局修复；同步设计书 v0.16、实现计划 v0.18、Core API v0.27、MCP v0.20 与版本对齐检查 37 项；库 schema 仍为 v14。 |
| v0.12 | 2026-12-20 | 补齐本地最终验收实测记录：阶段 3.2/3.3 改为 2026-12-20 Linux 本地实测（307 项 workspace、87 项前端、8 项桌面 Rust、Tauri debug 构建、Windows GNU clippy、37 项版本检查、Linux 归档校验与完整 HTTP 首搜冒烟、4 个端到端脚本与审计修复回归）；阶段 2/3.1 缺陷修复记录补充桌面播放舞台与部分失败重试（共 6 项）并引用测试；更新设计覆盖表证据与发布检查勾选，明确 Windows 原生/Arch 实机/GitHub Actions/真实模型/原生 GUI 点击/发布版桌面二进制未验证。 |
| v0.11 | 2026-12-19 | 同步阶段 3.2/3.3 实现状态：修正历次记录中过时的“后续交付/当前工具数”表述（标注为历史状态并指向已实现阶段）；设计覆盖表补充阶段 3.2/3.3 自动测试与文档引用；新增“阶段 3.2 实测验收记录”和“阶段 3.3 实测验收记录”小节，列明能力、测试入口与契约链接并标注最终实测/CI 工件/Windows 原生待最终验证；发布检查补充版本对齐命令。 |
