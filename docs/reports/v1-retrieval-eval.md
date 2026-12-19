# 阶段 1.3c 混合检索评估报告

| 项目 | 内容 |
|---|---|
| 版本 | v0.2 |
| 日期 | 2026-12-19 |
| 分支 / 提交 | `codex/acceptance-1-3` 基于 `8652cbf` 与本地 1.3 工作区 |
| 契约 | Core API v0.17、MCP v0.12 |
| 库格式 | library schema v10（`server.info.library_schema_version = 10`，对应 `CURRENT_SCHEMA_VERSION = 10`；OCR 任务引入 schema v10 迁移，长序列语义分段复用既有分析列、无额外迁移） |
| 样本 | 合成中性名称样本 8 份（颜色、方向、位置、帧时/循环/透明干扰项）+ 命名样本 4 份，共 12 份活跃资产 |
| 查询集 | [`crates/shiori-core/tests/fixtures/eval_queries.json`](../../crates/shiori-core/tests/fixtures/eval_queries.json)，version 1，14 条冻结查询（13 条排序查询 + 1 条 `no_result_hard_spec` 无解查询） |
| 模型 | 测试内本地确定性 `http_json` stub provider：`provider_id=stub`、`model=stub-model`、`version=1`，同一提供方完成文本与视觉向量、读时查询向量及第五轮短名单评分 |
| 索引 | 每个轮次同一临时库；冻结样本、查询集、`limit=10`（统计 Top-5）、结果级别（3 条帧级 + 其余资产级）与只读数据会话范围；评估前等待派生特征与词法索引覆盖全部 12 份样本 |

14 条冻结查询在四个独立新库中通过。加上图文向量后，13 条有解查询的首条结果均在可接受集合内，1 条无解查询返回空。另以真实 stdio 适配器执行手册的两步选材任务，在原样本和一组另建的菱形动画中分别选中 `f03`、`f02`。外部模型质量和原生 Windows 运行仍待实测。

## 冻结样本与夹具校验

`eval_queries.json` 为每份样本冻结了 `source_sha256`、`source_size_bytes`、`source_width`、`source_height`、整图 `pixel_sha256` 以及逐帧 `key/rect/empty/pixel_sha256`。评估测试在三处交叉核对，任一漂移即失败：

1. 生成到临时目录的源文件：文件哈希、字节数、PNG 尺寸、解码后 RGBA 整图像素哈希；
2. 规范化后的 FrameMap：帧数、帧键、矩形、空帧标志以及逐帧裁剪像素哈希（与源图的对应矩形独立裁剪比对）；
3. 通过 Core API 导入后的权威 Version：`assets.get` 返回的元数据、Blob 哈希/大小、技术事实尺寸/哈希与 FrameMap 帧键、矩形、空帧标志。

## 评估轮次与可复现配置

测试逐轮增加文本和图文向量。Core 在向量命中时自动进行 RRF 融合和确定性重排。第四轮在相同索引代次重跑第三轮，逐条比较顺序。第五轮对同一视觉提供方添加 `multimodal_rerank` 能力，单独测量可选模型重排的影响。

| 轮次 | 配置与数据状态 | 实际索引代次 | 覆盖（active/lexical/text_vec/visual_vec） | `query_embedding` 累计调用 |
|---|---|---:|---|---:|
| `lexical_baseline` | 无 provider、无向量、无派生语义建议；仅词法 + 确定性派生特征。帧级查询因 `result_level=frame` 标记 `rerank`，但中性样本无语料命中 | 38 | 12 / 12 / 0 / 0 | 0 |
| `text_vector` | 仅启用文本向量：12 份文本向量（8 份中性样本无权威文本，其文本向量为无效/零相似度）；无视觉向量 | 53 | 12 / 12 / 12 / 0 | 13 |
| `text_visual` | 文本向量 + 8 份中性样本的视觉帧向量；图文路由启用；词法/文本/视觉 RRF 融合与 rerank 自动生效 | 106 | 12 / 12 / 12 / 8 | 39 |
| `hybrid_rerank` | 与 `text_visual` 相同配置重跑；同一运行内逐查询候选 key 与顺序完全一致 | 106 | 12 / 12 / 12 / 8 | 65 |
| `multimodal` | 沿用相同模型版本和索引，启用前五张卡片中匹配帧的多模态重排 | 108 | 12 / 12 / 12 / 8 | 91 |

- 每轮使用同一只读会话访问独立 Core 进程。管理通道负责写入与维护。语义分析、OCR 和分段检索由独立集成测试验证。
- 每轮有 13 条排序查询。文本轮每条调用 1 次查询向量，后三轮每条调用 2 次。无解查询经硬过滤后无候选，调用数为零。新鲜度探针额外调用 8 次，查询向量共 99 次。第五轮另有 11 次多模态评分，逐项核对使用台账。
- 管理员通过视觉提供方的 `capabilities` 显式启用 `multimodal_rerank`。复用视觉策略的外发授权和库级预算。最多提交 5 张匹配帧，最终分增加 `0.006 × relevance`。测试覆盖模型改变顺序、分数数量或类型错误、超范围、额度耗尽和授权撤销。

## 指标口径与分母

排序指标以 13 条有解排序查询为分母（无解查询单独统计），每轮使用同一冻结查询集：

- **Recall@5**：逐查询 `|acceptable ∩ top5| / |acceptable|` 的宏平均（除以 13）。各查询 `acceptable` 数量为 1–4。
- **Top-5 命中率**：前 5 名含至少一个 `acceptable` 的查询数 / 13。
- **已知项 Top-5 命中率**：`category` 为 `exact`/`alias` 的已知项查询中，前 5 名含目标的查询数 / 有解已知项查询数（5 条：4 条 exact + 1 条 alias）。
- **探索式 Top-5 可用率**：`category=exploratory` 的有解探索查询中，前 5 名含至少一个可接受候选的查询数 / 有解探索查询数（2 条：中英文各 1 条）。
- **MRR**：每条排序查询在完整返回列表（limit 10）中首个可接受候选的倒数排名，按 13 条平均。
- **nDCG@5**：二值相关性 DCG@5 / IDCG@5，其中 IDCG 使用 `min(|acceptable|, 5)` 个理想命中，按 13 条平均。
- **有解空结果**：13 条有解排序查询中返回 0 个候选的数量（及比例）。
- **无解正确率 / 无解误返**：1 条 `expect_empty` 查询返回空结果的数量/总数；误返为无解查询实际返回的候选卡片数量。系统回显条件与调整建议由现有 `hybrid_no_result_suggestions_and_explicit_override_echo` 等测试覆盖。
- **硬约束违反数**：所有轮次所有返回卡片中，不满足 `interpretation.effective_filters` 的卡片数。
- **泄露数**：评估卡片不属于当前活跃资产或不属于当前版本的数量；新鲜度场景另行核对候选、facet、预览、链接、游标和会话撤销。
- **Top-5 内排除候选命中数**：Top-5 位置中命中 `excluded` 列表的候选数量；逐条候选 key、位置与证据见下文。
- **延迟**：测试内 `Instant` 单调时钟测量客户端 `assets.search` 端到端调用耗时（含同机回环传输、Core SQLite/向量打分、查询向量与启用的短名单模型调用；不含预览读取），每条查询记录耗时，总体用 nearest-rank 计算 p50/p95（`ceil(p*n)`）。所有轮次在同一次测试运行中顺序执行，Core 进程与 SQLite/OS 页缓存为热态，未刻意清缓存；未做冷启动测量。数值为本地观测，不代表发布环境或真实模型部署。

## 结果

### 分轮对照

下表记录 2026-12-18 第三次独立复测的热进程结果。各轮均为 14 条查询。

| 指标 | `lexical_baseline` | `text_vector` | `text_visual` | `hybrid_rerank` | `multimodal` |
|---|---:|---:|---:|---:|---:|
| Recall@5 | 0.487 | 0.487 | 1.000 | 1.000 | 1.000 |
| Top-5 命中率 | 8/13 | 8/13 | 13/13 | 13/13 | 13/13 |
| 已知项 Top-5 | 5/5 | 5/5 | 5/5 | 5/5 | 5/5 |
| 探索式 Top-5 | 0/2 | 0/2 | 2/2 | 2/2 | 2/2 |
| MRR | 0.615 | 0.615 | 1.000 | 1.000 | 1.000 |
| nDCG@5 | 0.515 | 0.515 | 0.988 | 0.988 | 0.988 |
| 有解返回空结果 | 5/13 | 5/13 | 0/13 | 0/13 | 0/13 |
| 无解正确 / 误返候选 | 1/1 / 0 | 1/1 / 0 | 1/1 / 0 | 1/1 / 0 | 1/1 / 0 |
| 硬约束违反数 | 0 | 0 | 0 | 0 | 0 |
| 权限、已删除或旧版本泄露数 | 0 | 0 | 0 | 0 | 0 |
| Top-5 内排除候选命中数 | 0 | 0 | 9 | 9 | 9 |
| p50 / p95（ms） | 19.358 / 29.878 | 34.928 / 37.050 | 41.483 / 42.844 | 39.610 / 43.153 | 65.194 / 72.728 |

- 8 份无描述样本缺少可用的权威文本。加入文本向量后，只有 6 条查询产生文本向量命中，探索式和无描述帧级的 5 条查询仍为空。
- 加入图文向量后，探索式查询的前 3 名覆盖标注的三个播放变体，三条帧级查询的前 4 名均为正确阶段。多模态评分在这次复测中保持了相同的 Top-5，p95 比第四轮增加 29.575 ms。该能力默认关闭。
- 原四轮记录的混合 MRR 为 0.962，nDCG@5 为 0.959，p50/p95 为 37.755/42.133 ms。复查发现 `exact_zh_title` 的中文标题与英文别名在融合分相同的情况下会按随机 ID 排名。现在同分先比较原始词法分，再按 ID 排序，回归测试要求精确中文标题居首。四次独立复测第五轮 MRR 均为 1.000，nDCG@5 均为 0.988。
- 最初试验中模型加分系数 0.05 使中文精确项跌到第 4 位，静态图排到峰值查询首位。最终将模型加分限制在 0.006 以内，动作阶段证据限序列帧，静态图仍可经普通视觉路线命中。

### 图文、混合复跑与多模态轮的分片结果

| 分片 | 查询数 | Recall@5 | Top-5 命中率 | MRR | nDCG@5 | 有解空结果 |
|---|---:|---:|---:|---:|---:|---:|
| category: exact | 4 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| category: alias | 1 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| category: multi_constraint | 2 | 1.000 | 1.000 | 1.000 | 0.920 | 0 |
| category: exploratory | 2 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| category: frame | 4 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| group: named（精确/别名） | 5 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| group: undescribed（探索式） | 2 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| group: undescribed_frame（无描述帧级） | 3 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| group: mixed（多重约束） | 2 | 1.000 | 1.000 | 1.000 | 0.920 | 0 |
| group: other（方向） | 1 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| language: zh | 6 | 1.000 | 1.000 | 1.000 | 0.987 | 0 |
| language: en | 6 | 1.000 | 1.000 | 1.000 | 0.987 | 0 |
| language: mixed（跨语言别名） | 1 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |
| level: asset | 10 | 1.000 | 1.000 | 1.000 | 0.984 | 0 |
| level: frame | 3 | 1.000 | 1.000 | 1.000 | 1.000 | 0 |

词法基线的对应分片：命名 5 条 Recall@5 1.000 / MRR 1.000；探索式 2 条 0.000 / 0.000；无描述帧级 3 条 0.000 / 0.000；多重约束 2 条 0.500 / 1.000；方向 1 条 0.333 / 1.000；中文 6 条 0.639 / 0.833；英文 6 条 0.250 / 0.333；跨语言 1 条 1.000 / 1.000；资产级 10 条 0.633 / 0.800；帧级 3 条 0.000 / 0.000。`text_vector` 轮的分片与基线相同。

### 逐查询延迟（ms）

| 查询 | lexical_baseline | text_vector | text_visual | hybrid_rerank | multimodal |
|---|---:|---:|---:|---:|---:|
| `exact_zh_title` | 20.881 | 37.050 | 42.844 | 39.680 | 66.030 |
| `exact_short_zh` | 12.493 | 34.314 | 41.724 | 36.879 | 52.159 |
| `exact_en_alias` | 21.622 | 35.980 | 42.680 | 41.059 | 64.470 |
| `exact_series` | 12.499 | 34.125 | 40.992 | 37.251 | 41.117 |
| `multilingual_alias` | 19.358 | 35.889 | 41.654 | 39.610 | 56.644 |
| `multi_zh` | 15.240 | 36.737 | 42.567 | 38.310 | 71.039 |
| `multi_en` | 24.140 | 34.928 | 41.970 | 38.965 | 68.806 |
| `explore_zh` | 15.491 | 34.721 | 40.727 | 39.422 | 72.102 |
| `explore_en` | 20.957 | 32.995 | 42.720 | 39.686 | 65.491 |
| `no_result_hard_spec` | 16.740 | 33.291 | 36.794 | 33.936 | 34.408 |
| `frame_peak` | 20.733 | 35.531 | 41.483 | 41.064 | 65.194 |
| `frame_start` | 29.878 | 34.621 | 41.333 | 41.257 | 72.728 |
| `frame_fade` | 18.156 | 35.305 | 40.944 | 43.153 | 71.886 |
| `direction_zh` | 25.495 | 35.271 | 39.876 | 42.139 | 63.397 |

基线与文本轮的 `rerank` 模式分别出现 3 次与 9 次。后三轮均为词法 14 次、文本向量 6 次、视觉向量 11 次、帧索引 3 次、重排 11 次。`modes_used` 记录路径，模型调用次数来自提供方与 Core 用量台账。

### 每轮候选与证据

后 3 轮在这次复测中逐条 Top-5 相同。表中保留夹具键名和帧键，空结果记为“空”。测试开启 `SHIORI_EVAL_VERBOSE=1` 时逐卡输出 `eval_evidence`，包括词法字段、视觉命中帧、派生特征、融合分和可选模型分。

| 查询 | 词法 | 加入文本向量 | 加入图文向量、复跑、可选重排 |
|---|---|---|---|
| `exact_zh_title` | `named_upward`、`named_en` | `named_upward`、`named_en`、`named_series` | `named_upward`、`named_en`、`n_gray_up_top`、`n_red_up`、`n_gray_up_24fps` |
| `exact_short_zh` | `named_upward` | `named_upward` | `named_upward` |
| `exact_en_alias` | `named_en`、`named_upward`、`named_red` | `named_en`、`named_upward`、`named_series`、`named_red` | `named_en`、`named_upward`、`n_gray_up_top`、`n_red_up`、`n_gray_up_24fps` |
| `exact_series` | `named_series` | `named_series` | `named_series` |
| `multilingual_alias` | `named_en`、`named_upward`、`named_red` | `named_en`、`named_upward`、`named_series`、`named_red` | `named_en`、`named_upward`、`n_gray_up_top`、`n_red_up`、`n_gray_up_24fps` |
| `multi_zh` | `named_upward` | `named_upward` | `named_upward`、`n_gray_up_top`、`n_gray_up_bottom`、`n_gray_down`、`n_red_up` |
| `multi_en` | `named_upward` | `named_upward` | `named_upward`、`n_gray_up_top`、`n_gray_up_bottom`、`n_gray_down`、`n_red_up` |
| `explore_zh` | 空 | 空 | `n_gray_up_8f_loop`、`n_gray_up_24fps`、`n_gray_up_bottom`、`n_gray_up_top`、`n_red_up` |
| `explore_en` | 空 | 空 | `n_gray_up_8f_loop`、`n_gray_up_24fps`、`n_gray_up_bottom`、`n_gray_up_top`、`n_red_up` |
| `no_result_hard_spec` | 空 | 空 | 空 |
| `frame_peak` | 空 | 空 | `n_gray_up_top#f03`、`n_gray_up_24fps#f03`、`n_gray_up_bottom#f03`、`n_gray_up_8f_loop#f03`、`n_gray_down#f03` |
| `frame_start` | 空 | 空 | `n_gray_up_top#f00`、`n_gray_up_24fps#f00`、`n_gray_up_8f_loop#f00`、`n_gray_up_bottom#f00`、`n_gray_down#f00` |
| `frame_fade` | 空 | 空 | `n_gray_up_top#f06`、`n_gray_up_24fps#f06`、`n_gray_up_8f_loop#f07`、`n_gray_up_bottom#f06`、`n_gray_down#f06` |
| `direction_zh` | `named_upward` | `named_upward` | `named_upward`、`n_gray_up_top`、`n_gray_up_bottom`、`n_gray_down`、`n_red_up` |

2026-12-19 修复完整文件名查找后，在第四个新库重复五轮。与上表对照，70 组结果的首项或空结果全部相符，55 组 Top-5 顺序完全相同。其余差异涉及 `exact_zh_title`、`exact_en_alias`、`multilingual_alias`、`frame_start`、`frame_fade` 在后三轮的次位候选。相同视觉相似度按 `asset_id` 排序，新导入生成的 ID 会影响这些候选的名次。同一库、同一索引代次的第三轮与第四轮逐条顺序一致。完整文件名的额外 36 次查找见[本地纹理补充验证](../handbook/04-acceptance.md#本地纹理补充验证)。

### Top-5 内排除候选明细

9 个位置来自中英文探索各 2 个、三条帧级查询各 1 个和方向查询 2 个。全部满足查询的硬约束。下表列出第五轮命中帧、实际相似度与重排前后的分数。

| 查询 | 位置 | 候选 | 命中帧及视觉相似度 | 确定性分 → 多模态分 | 干扰原因 |
|---|---:|---|---|---|---|
| `explore_zh` | 4 | `n_gray_up_top` | `f03` / 0.8715 | 0.041487 → 0.046716 | 灰白且向上，起点偏高 |
| `explore_zh` | 5 | `n_red_up` | `f06` / 0.3495 | 0.035173 → 0.037270 | 向上运动，颜色为红色 |
| `explore_en` | 4 | `n_gray_up_top` | `f03` / 0.8715 | 0.041487 → 0.046716 | 灰白且向上，起点偏高 |
| `explore_en` | 5 | `n_red_up` | `f06` / 0.3495 | 0.035173 → 0.037270 | 向上运动，颜色为红色 |
| `frame_peak` | 5 | `n_gray_down#f03` | `f03` / 0.6537 | 0.046463 → 0.050386 | 灰白色，运动方向向下 |
| `frame_start` | 5 | `n_gray_down#f00` | `f00` / 0.8776 | 0.050314 → 0.055579 | 灰白色，运动方向向下 |
| `frame_fade` | 5 | `n_gray_down#f06` | `f06` / 0.7301 | 0.045289 → 0.049670 | 灰白色，运动方向向下 |
| `direction_zh` | 4 | `n_gray_down` | `f00` / 0.8754 | 0.034006 → 0.039259 | 灰白色，运动方向向下 |
| `direction_zh` | 5 | `n_red_up` | `f06` / 0.3321 | 0.030785 → 0.032777 | 向上运动，颜色为红色 |

红蓝干扰项的证据分相同，独立建库时最终次序可随资产 ID 变化。多重约束查询的 `excluded` 命中数为零。前一轮在三条帧级查询中都给静态图 `n_opaque_static#f00` 加动作阶段分，修复后第五名为时间阶段相符、方向相反的序列帧。

## 新鲜度验收

在 `retrieval_evaluation_baseline_vs_hybrid` 的同一测试中执行以下检查（`admin.maintenance.pause_index` 仅暂停 outbox/index/预览派生消费，分析调度与 `query_embedding` 读时调用继续可用；`pause_index` 不使 `server.info.derived_paused` 变为 true，但检索卡 `processing.derived_paused` 反映合并暂停状态）：

| 检查项 | 实测结果 |
|---|---|
| 预热与基线 | 预热 `named_series`、`named_red` 的 contact_sheet 预览并读取 PNG 缓存；基线 facets：`asset_class` frame_sequence=11/static_image=1，`frame_structure_mode` grid=11/single=1，`playback_frame_count` 7=7/8=1/4=3，`total_active=12`；捕获全量查询（limit=11）的游标 |
| 暂停索引消费 | `pause_index` 返回 `index_paused=true`；`server.info.derived_paused=false`；查询卡 `processing.derived_paused=true` |
| 暂停期间换版 `named_series` | 新 Version 生成；搜索只返回新版本（`version_id == new_version_id`，无旧版本卡）；`processing.search_index=Pending`、`processing.previews=Pending`；`preview_ref` 指向新版本且 `preview_id != old_preview_id`；`inline_preview` 省略且 `truncation_reasons` 含 `inline_preview_not_ready`；`previews.get` 新版本返回匹配 `preview_ref` 的清单且帧编号 `index=0..n-1, label=index+1`；暂停且缓存缺失时 `previews.read` 返回 `conflict`/`reason=derived_paused`；旧预览显式按 `preview_id` 读取仍返回旧版本清单与旧 PNG 哈希（历史版本显式读取）；`content.read` 无版本返回新版本、显式旧版本返回旧版本；facets 计数不变；旧游标仍有效并返回当前版本；底层 `search_documents` 仍为旧版本、outbox 仍有积压（证明索引滞后） |
| 暂停期间移入回收站 `named_red` | 查询“赤红下坠”不再返回已删除资产；全量结构化查询返回 11 个活跃资产且无 `named_red`，所有卡片版本等于当前活跃版本；facets 更新为 frame_sequence=10/static_image=1，grid=10/single=1，playback 7=7/4=2/8=1；原 offset=11 游标重放返回 `invalid_request`/`reason=invalid_cursor`（活跃数减少到 11）；搜索结果不再暴露被删资产 `preview_ref` |
| 权限/会话变化与撤销 | `admin.session.set_tier` 在 `read_only` 与 `metadata_write` 间切换后 `session.info.effective_tier` 立即反映；只读查询仍可用且不包含已删除资产；撤销后 `assets.search`、`facets.list`、`previews.get`、`previews.read`、`content.read` 均返回 `unauthenticated`（`reason=session_revoked`） |
| 恢复索引消费 | `resume_index` 返回 `index_paused=false`；等待 `search_documents` 更新为新版本且 outbox 清空；`index_generation` 由 110 增至 116；换版资产搜索恢复新版本、`search_index=Ready`、内联 contact_sheet 预览重新可用且与 `previews.read` 返回清单/字节一致；全量查询仍为 11 个活跃资产且无 `named_red`；再次查询“赤红下坠”仍无被删资产；facets 仍为 frame_sequence=10/static_image=1 |
| 卡片/预览编号与链接 | 搜索结果通过 `preview_ref.preview_id` 暴露确定性预览 ID（MCP 由其派生 `shiori://preview/<preview_id>` 资源链接；`content.read` 版本与哈希同步核对）；换版后 `preview_ref.asset_id/version_id` 与卡片一致，旧 `preview_id` 不再指向新版本；恢复后 `inline_preview.manifest == previews.read.preview` |
| 泄露计数 | 评估查询 + 新鲜度/恢复探针累计泄露 0；硬约束违反 0 |

补充的预览模式一致性测试 `hybrid_preview_modes_share_card_order_and_numbering` 覆盖：

- 同一查询、同一索引代次下 `contact_sheet` 与 `filmstrip` 的资产级卡片顺序（asset_id/version_id）、`modes_used` 和 `index_generation` 完全一致；
- 两种模式下同一资产暴露相同的帧键、帧索引与 1 起始编号映射（`index=i, label=i+1`）；每张卡的 `preview_ref` 与 `inline_preview.preview` 的 `preview_id/asset_id/version_id/kind` 一致；
- 结构化全量查询包含静态图：filmstrip 对静态图不生成预览（`preview_ref/inline_preview` 为 None，`truncation_reasons` 含 `inline_preview_unavailable`），但卡片顺序仍与 contact_sheet 相同；contact_sheet 的静态图帧编号为 `f00`/label 1；
- 帧级查询下两种预览模式的卡片顺序一致，帧卡的 `frame_label`、`time_ms` 对应预览中同键帧首次出现的编号和时间。`frame_index` 保留原始槽位，倒序 `f06` 对应槽位 6 和播放编号 1；同一资产的多张帧卡共享该资产预览 `preview_id`，卡片编号（结果顺序 1..N，MCP `Card N`）与预览编号映射稳定。

## 通过 MCP 选材

在两个独立临时库中分别启动 Core 和 `shiori-mcp`。用只读会话初始化 stdio 连接，启用与第五轮相同的提供方和重排能力。第一库使用冻结集，第二库使用独立生成的 6 份菱形动画。每个库各调用两次 `search_assets`，两次都设 `limit=5`、`filters.missing_fields=["title","summary","description","tags"]`，请求 4 列、内联的 `contact_sheet`。

1. 第一次查询“适合角色脚下的灰白色向上爆发特效”。以灰白色、从下部开始、向上运动为依据，接受时长、帧率或循环不同的变体。两库的前三名各覆盖 3 个可接受变体。
2. 第二次查询“适合角色脚下的灰白色向上爆发特效 7帧 12 FPS 单次播放 峰值”。逐卡核对当前版本、预览清单的版本、图片块与内联 PNG 的字节，再按联络表的编号确认面积最大的帧。两库的目标都升至首位。

| 样本 | 复测时的目标版本 | 首次排名 → 加条件后的排名 | 最佳帧及预览编号 |
|---|---|---|---|
| 冻结集 `n_gray_up_bottom` | `1e909623-7d63-4e75-9651-568250244f35` | 3 → 1 | `f03`，第 4 帧 |
| 保留集 `h2.png` | `c53bb568-7035-424e-952d-8458ccdbadb3` | 2 → 1 | `f02`，第 3 帧 |

版本 ID 由每次入库生成。复现保留集时，将 7 张 64 × 64 透明 RGBA 帧横排。第 `i` 帧从 0 计数，菱形中心为 `(22, 52−6i)`，半径依次为 3、7、11、8、6、4、2。到中心的曼哈顿距离小于等于半径的像素取 `(213,217,221,255)`。按 `hybrid_search.rs` 的 `encode_png` 编码，目标文件 SHA-256 为 `6c05090d233af032572d019af1567a4460bc4675c077f5cc7e7a1eb02f03d5fe`。目标按 12 FPS 单次播放，另五份分别改为向下运动（`y=14+6i`）、蓝色（`45,65,209,255`）、上方起步（`y=22−3i`）、20 FPS 和循环播放。后两个变体共享目标文件的像素，靠播放条件区分。

| 任务与调用 | 耗时（ms） | stdio 响应字节 | 图片数 | PNG 字节 | 文本字符 | 文本 UTF-8 字节 | 文本估算 token |
|---|---:|---:|---:|---:|---:|---:|---:|
| 冻结集探索 | 186.214 | 483621 | 5 | 166872 | 9786 | 9914 | 2494 |
| 冻结集加条件 | 174.471 | 474210 | 5 | 162633 | 10541 | 10699 | 2694 |
| 保留集探索 | 165.058 | 473144 | 5 | 163196 | 9629 | 9757 | 2455 |
| 保留集加条件 | 136.659 | 381166 | 4 | 130587 | 8630 | 8788 | 2217 |

两次任务各用 2 次工具调用，选对版本与峰值帧 2/2，误选 0/2，超时与重试均为 0/4。两次任务的工具等待时间合计分别为 360.685 ms 和 301.717 ms，单次调用 p95 为 186.214 ms。计时从写入工具调用到读完一行响应，连接初始化与选材判断耗时另计。响应字节包含换行和 JSON 中的全部编码，PNG 按图片块解码计数。文本只统计 `content` 的文本块，按每 4 个 ASCII 字符约 1 token、每个其他字符约 1 token 取整。图片 token 与真实客户端账单待实测。

## 复现命令

```bash
SHIORI_EVAL_VERBOSE=1 cargo test -p shiori-core --test hybrid_search retrieval_evaluation_baseline_vs_hybrid --locked -- --nocapture
cargo test -p shiori-core --test hybrid_search --test search_1_3c_regression --test frame_modes --test semantic_long --test analysis --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

第一条命令从空库导入 12 份冻结样本，等待派生特征与词法索引就绪后跑五轮查询和新鲜度检查。`SHIORI_EVAL_VERBOSE=1` 输出逐查询延迟、候选键和逐卡 `eval_evidence`。断言覆盖摘要与帧结构、模型协议、同代次排序、召回与无解、硬约束和泄露、查询向量 91 次（含新鲜度共 99 次）及多模态重排 11 次。后三轮均要求 MRR、nDCG@5 至少为 0.95。MCP 选材按上节协议单独执行。

| 回归用例 | 核对内容 |
|---|---|
| `search_rechecks_session_and_catalog_after_query_embedding` | 查询向量返回期间移入回收站、撤销会话，返回前复查可见性 |
| `full_filename_lookup_preserves_spelling_filters_and_budget` | 完整文件名查找优先匹配原始拼写，保留显式约束，模型调用为零 |
| `visual_duplicates_collapse_before_paging_and_preserve_playback_variants` | 近似副本在分页前合并，帧率、循环和起始位置不同的素材各自保留 |
| `multimodal_rerank_checks_shortlist_budget_and_output` | 短名单评分、用量、预算、授权与非法响应降级 |
| `same_frame_map_sequences_reverse_and_interleaved_are_independent` | 共享 FrameMap 的多条序列各自按播放顺序确定方向、时间和编号 |
| `long_sequence_semantic_segments_budget_restart_and_search` | 按实际分段清单解析模型给出的编号，定位 256 帧序列的 `f128` |

## 实测环境与适用范围

Linux 7.3.9-1-cachyos x86_64，AMD Ryzen 5 5600H（12 逻辑 CPU），约 13 GiB 内存，`rustc 1.99.1`、`cargo 1.99.1`。测试使用未优化的调试构建，独立 Core 进程和同机回环 HTTP 提供方，单线程顺序查询，进程及页缓存已预热。四次独立评估均通过，表中一轮完整五组对照及新鲜度检查用时 6.70 秒。工作区 186 项测试通过，其中混合检索 17 项、专项回归 7 项。平台与构建结果见[验收记录](../handbook/04-acceptance.md#阶段-13-实测验收记录)。

- 资产卡通过 `matched_frame_key` 提供单个最佳帧。前五名仍有 9 个位置落入软意图排除清单，分布在第 4、5 名。对起点、方向、颜色的区分仍有改进空间。
- 12 份冻结样本、14 条查询和 6 份保留样本均为合成素材。保留集仅复测两步选材。已知项 5 条、探索式 2 条和 MCP 任务 2 次的样本量较小。
- 文本与视觉使用本地确定性 8 维向量，重排、OCR 和长序列语义也由本地测试提供方响应。真实模型的召回、排序、OCR 准确率、费用与延迟，以及冷启动和并发负载表现仍待实测。
