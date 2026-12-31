/** Chinese labels for Core's stable snake_case names; unknown values pass through. */

import type { ApiError } from "./types/index.ts";
import { formatTime } from "./format.ts";
import { errorReason, isCapabilityMissing } from "./transport.ts";

type LabelMap = Record<string, string>;

export function label(map: LabelMap, value: string | undefined | null): string {
  if (value === undefined || value === null || value === "") return "";
  return map[value] ?? value;
}

export const FIELD_LABELS: LabelMap = {
  title: "标题",
  summary: "摘要",
  description: "描述",
  category: "分类",
  series: "系列",
  applicable_scenes: "适用场景",
  avoid_scenes: "不适用场景",
  notes: "备注",
  tags: "标签",
  relations: "资产关系",
  collections: "所属集合",
  "placement.path": "位置路径",
  frame_structure: "帧结构",
  grid: "网格",
  frames: "帧列表",
  sequences: "播放序列",
  rect: "帧矩形",
  fps: "FPS",
  frame_durations_ms: "逐帧时长",
  trash_retention_seconds: "回收站保留秒数",
  library_dir: "库目录",
  runtime_dir: "运行时目录",
  path: "路径",
  destination: "目标路径",
  backup_path: "备份路径",
  target_path: "恢复目标路径",
  expected_snapshot_sha256: "期望快照摘要",
  relative_dir: "相对目录",
  scope: "范围",
  mode: "模式",
  selection: "选择",
  sequence: "序列",
  frame_keys: "帧键列表",
  timing: "计时",
  loop: "循环",
  pivot: "pivot",
  placement: "位置",
  metadata: "元数据",
  delivery_id: "交付 ID",
  delivery_item_index: "交付项下标",
  approval_id: "审批 ID",
  decision: "决定",
  reason: "原因",
  policy: "策略",
  planned_changes: "计划变化数",
  threshold: "阈值",
  max_pending: "待审上限",
  frame_key: "帧键",
  item_index: "条目下标",
  asset_id: "资产 ID",
  current_version_id: "当前版本 ID",
  status: "状态",
  config_path: "配置文件路径",
  default_name: "文件名",
  max_bytes: "大小上限",
  max_files: "文件数上限",
};

export const TIER_LABELS: LabelMap = {
  read_only: "只读",
  metadata_write: "可整理元数据",
  full_content_write: "可改内容",
};

export const TIER_DESCRIPTIONS: LabelMap = {
  read_only: "只能搜索、查看和读取素材",
  metadata_write: "可补全或修改标题、标签等描述字段",
  full_content_write: "可移动、替换、删除素材并导出内容",
};

export const AGENT_GROUP_STATUS_LABELS: LabelMap = {
  waiting: "等待首次连接",
  connected: "已连接",
  inactive: "未连接",
  unnamed: "未命名连接",
};

export const SETTINGS_SECTION_LABELS: LabelMap = {
  workspace: "工作区与库",
  ai: "AI 与分析",
  delivery: "导出与交付",
  backup: "数据与备份",
  rules: "高级规则与权限",
  diagnostics: "系统与诊断",
};

export const SESSION_STATUS_LABELS: LabelMap = {
  active: "有效",
  expired: "已过期",
  revoked: "已撤销",
};

export const JOB_STATUS_LABELS: LabelMap = {
  queued: "排队中",
  running: "执行中",
  succeeded: "成功",
  partial: "部分成功",
  failed: "失败",
  cancelled: "已取消",
};

export const JOB_KIND_LABELS: LabelMap = {
  import_commit: "导入提交",
  analysis_batch: "分析批次",
  export_assets: "受控导出",
  save_as: "另存为新资产",
};

export const DELIVERY_STATUS_LABELS: LabelMap = {
  queued: "排队中",
  running: "交付中",
  delivered: "已交付",
  failed: "失败",
};

export const EXPORT_MODE_LABELS: LabelMap = {
  frames: "帧输出",
  source_files: "源文件",
};

export const EXPORT_SCOPE_LABELS: LabelMap = {
  sequence: "按序列",
  frames: "指定帧",
  all: "全部槽位",
};

export const EXPORT_ITEM_STATUS_LABELS: LabelMap = {
  succeeded: "成功",
  failed: "失败",
};

export const APPROVAL_STATUS_LABELS: LabelMap = {
  pending: "待审批",
  approved: "已批准",
  denied: "已拒绝",
  expired: "已过期",
  revoked: "已撤销",
  consumed: "已执行",
};

export const APPROVAL_ACTION_LABELS: LabelMap = {
  "session.set_tier": "提升会话档位",
  "admin.retention.purge": "提前物理清除",
  "assets.trash": "批量移入回收站",
  "assets.update_metadata": "写入受限字段",
  "assets.revert_metadata": "回退受限字段",
};

export const APPROVAL_DECISION_LABELS: LabelMap = {
  approve: "批准",
  deny: "拒绝",
};

export const OUTPUT_SCOPE_ACTION_LABELS: LabelMap = {
  granted: "授予",
  revoked: "撤销",
};

export const TASK_KIND_LABELS: LabelMap = {
  semantic_analysis: "语义分析",
  text_embedding: "文本向量",
  visual_embedding: "视觉向量",
  ocr: "画面文字",
  query_embedding: "查询向量",
  multimodal_rerank: "多模态重排",
};

export const TRIGGER_LABELS: LabelMap = {
  auto: "自动",
  manual: "手动",
  scheduled: "定时",
};

export const WAIT_REASON_LABELS: LabelMap = {
  derived_paused: "派生已暂停",
  task_disabled: "任务未启用",
  outbound_not_authorized: "未授权外发",
  provider_missing: "缺少提供方",
  provider_disabled: "提供方已禁用",
  outside_schedule: "不在时间窗内",
  waiting_budget: "等待预算",
};

export const SOURCE_KIND_LABELS: LabelMap = {
  import: "导入",
  ai: "AI",
  human: "人工",
  admin: "管理员",
  system: "系统",
};

export const REVIEW_LABELS: LabelMap = {
  unreviewed: "未复核",
  accepted: "已复核",
};

export const PREVIEW_KIND_LABELS: LabelMap = {
  frame: "单帧",
  contact_sheet: "联络表",
  filmstrip: "帧条",
  slot_overlay: "槽位图",
};

export const BACKGROUND_LABELS: LabelMap = {
  checkerboard: "棋盘格",
  light: "浅色",
  dark: "深色",
};

export const RELATION_LABELS: LabelMap = {
  variant_of: "变体",
  alternative_to: "替代",
  references: "引用",
  derived_from: "派生自",
};

export const ASSET_CLASS_LABELS: LabelMap = {
  static_image: "静态图",
  frame_sequence: "帧序列",
  document: "文档",
  timed_media: "音视频",
  model: "模型",
  bundle: "压缩包",
  opaque: "不透明文件",
};

export const FRAME_MODE_LABELS: LabelMap = {
  single: "单图",
  grid: "规则网格",
  explicit: "显式帧",
  files: "多文件",
};

export const DETECT_SOURCE_LABELS: LabelMap = {
  atlas_description: "图集描述",
  detected: "自动检测",
  single: "单图回退",
};

export const GRID_ORDER_LABELS: LabelMap = {
  row_major: "行优先",
  column_major: "列优先",
};

export const WARNING_LABELS: LabelMap = {
  timing_assumed: "播放计时为默认值",
  grid_margin_unused: "网格未覆盖全部边距",
  empty_slot_not_in_sequence: "空槽未被序列引用",
  sequence_includes_empty_frame: "序列包含空帧",
  draft_preview_skipped: "草稿预览已跳过",
};

export function warningLabel(code: string | undefined): string {
  return code ? label(WARNING_LABELS, code) || code : "";
}

export const LIFECYCLE_LABELS: LabelMap = {
  active: "活跃",
  trashed: "回收站",
  purged: "已清除",
};

export const FIELD_POLICY_MODE_LABELS: LabelMap = {
  open: "开放",
  restricted: "受限",
};

export const PRINCIPAL_KIND_LABELS: LabelMap = {
  ai: "AI",
  human: "人类",
  admin: "管理员",
};

export const BATCH_STATUS_LABELS: LabelMap = {
  succeeded: "成功",
  partial: "部分成功",
  failed: "失败",
};

export const UPDATE_STATUS_LABELS: LabelMap = {
  updated: "已更新",
  unchanged: "无变化",
  would_update: "将更新",
  would_unchanged: "将无变化",
  would_apply: "将应用",
  failed: "失败",
  reviewed: "已复核",
  would_review: "将复核",
  applied: "已应用",
  reverted: "已回退",
  would_revert: "将回退",
  moved: "已移动",
  would_move: "将移动",
  trashed: "已移入回收站",
  would_trash: "将移入回收站",
  restored: "已恢复",
  would_restore: "将恢复",
  purged: "已清除",
  would_purge: "将清除",
};

export const UNIT_STATUS_LABELS: LabelMap = {
  succeeded: "成功",
  failed: "失败",
  waiting: "等待",
  stale: "已过期",
  queued: "排队中",
  running: "执行中",
  unknown: "未知",
  skipped: "已跳过",
};

export const USAGE_STATUS_LABELS: LabelMap = {
  reserved: "已预留",
  succeeded: "成功",
  failed: "失败",
  unknown: "结果未知",
  cancelled: "已取消",
};

export const PROCESSING_LABELS: LabelMap = {
  ready: "就绪",
  pending: "处理中",
  missing: "缺失",
};

export const EVENT_LABELS: LabelMap = {
  "asset.created": "资产创建",
  "asset.version_created": "新版本",
  "asset.metadata_updated": "元数据更新",
  "asset.metadata_reverted": "元数据回退",
  "asset.metadata_reviewed": "元数据复核",
  "asset.metadata_merged": "元数据合并",
  "asset.frame_structure_merged": "帧结构合并",
  "asset.moved": "位置变更",
  "asset.trashed": "移入回收站",
  "asset.restored": "从回收站恢复",
  "asset.purged": "物理清除",
  "collection.created": "集合创建",
  "collection.updated": "集合更新",
  "collection.deleted": "集合删除",
  "job.updated": "任务状态",
  "session.changed": "会话变更",
  "export.delivered": "导出已交付",
  "export.failed": "导出失败",
  "approval.requested": "审批请求",
  "approval.decided": "审批决定",
  "approval.executed": "审批已执行",
  "approval.revoked": "审批撤销",
  "approval.expired": "审批过期",
  "library.restored": "库已恢复",
};

export const BACKUP_ISSUE_LABELS: LabelMap = {
  manifest_missing: "缺少 backup.json",
  manifest_unreadable: "无法读取 backup.json",
  manifest_invalid_json: "backup.json 不是合法 JSON",
  manifest_schema_unsupported: "备份清单 schema 不受支持",
  manifest_not_canonical: "备份清单不是规范化 JSON",
  catalog_missing: "缺少 catalog.db",
  catalog_sha256_mismatch: "catalog.db 摘要不一致",
  library_meta_missing: "缺少 library.json",
  library_meta_sha256_mismatch: "library.json 摘要不一致",
  library_meta_mismatch: "library.json 与清单不一致",
  blob_missing: "缺少 Blob 文件",
  blob_size_mismatch: "Blob 大小不一致",
  blob_sha256_mismatch: "Blob 摘要不一致",
  blob_list_mismatch: "Blob 列表与清单不一致",
  count_mismatch: "数量统计不一致",
  catalog_integrity_failed: "catalog.db 完整性检查失败",
  foreign_key_violation: "catalog.db 外键检查失败",
  schema_newer_than_supported: "备份 schema 高于当前支持版本",
  reference_integrity_failed: "备份引用完整性检查失败",
};

export const JOB_FINDING_LABELS: LabelMap = {
  stuck_running: "长时间运行的执行中任务",
  queued_no_runner: "排队但无可用 runner 的任务",
  retrying: "正在重试的非终态任务",
  derived_paused: "派生处理已暂停",
  index_paused: "索引消费已暂停",
  outbox_backlog: "outbox 积压",
  reconcile_pending: "搜索索引等待重建",
};

export const REASON_LABELS: LabelMap = {
  not_implemented: "当前 Core 尚未实现该方法",
  unknown_method: "当前 Core 不认识该方法",
  method_not_allowed: "该方法不允许从桌面窗口调用",
  not_connected: "尚未连接到 Core",
  transport_error: "无法连接 Core",
  worker_failed: "后台任务异常结束",
  no_transport: "没有可用的传输通道",
  field_not_writable: "字段不可写入（只读事实或未知字段）",
  invalid_type: "类型不正确",
  too_long: "内容超长",
  tag_conflict: "同一标签不能同时添加和移除",
  invalid_relation_kind: "不支持的关系类型",
  duplicate_choice: "同一字段有重复的合并选择",
  missing_value: "人工合并决定缺少取值",
  field_not_conflicting: "字段没有冲突，不能指定合并决定",
  invalid_base_revision: "合并基线修订超出范围",
  invalid_base_version: "合并基线版本不属于该资产",
  self_relation: "不能引用资产自身",
  invalid_value: "取值不合法",
  out_of_range: "取值超出范围",
  unknown_field: "未知字段",
  missing_field: "缺少必填字段",
  field_missing: "字段当前没有值",
  field_restricted: "字段受策略限制",
  human_value_protected: "人工值保护",
  review_requires_human: "复核只能由人类主体执行",
  asset_not_active: "资产不在活跃状态",
  derived_paused: "派生处理已暂停",
  session_revoked: "会话已撤销",
  session_expired: "会话已过期",
  invalid_token: "令牌无效或不属于该通道",
  missing_token: "缺少令牌",
  collection_name_exists: "集合名称已存在",
  windows_not_allowed: "只有定时触发允许时间窗",
  alias_conflict: "别名与其他受控词冲突",
  path_not_allowed: "路径不允许",
  not_absolute_or_missing: "路径必须是已存在的绝对目录",
  not_absolute: "路径必须是绝对路径",
  paths_overlap: "运行时目录不能与库目录相同或互相包含",
  binary_not_found: "找不到独立的 shiori-core 可执行文件",
  mcp_binary_not_found: "找不到独立的 shiori-mcp 可执行文件",
  mcp_http_start: "无法启动本地 HTTP MCP 服务",
  mcp_http_spawn: "无法启动本地 HTTP MCP 服务",
  mcp_http_exited: "本地 HTTP MCP 服务在就绪前退出",
  mcp_http_timeout: "等待本地 HTTP MCP 服务就绪超时",
  mcp_http_ready_invalid: "本地 HTTP MCP 服务就绪信息无效",
  mcp_http_token_missing: "本地 HTTP MCP 服务未返回会话令牌",
  mcp_http_dir: "无法准备本地 HTTP MCP 运行时目录",
  already_running: "该运行时目录已有 Core 在运行",
  start_failed: "无法启动 shiori-core 进程",
  start_exited: "Core 在就绪前退出",
  start_timeout: "等待 Core 就绪超时",
  shutdown_timeout: "等待 Core 停止超时",
  lifecycle_unavailable: "当前传输通道不支持管理 Core 进程",
  desktop_unavailable: "当前环境不支持该桌面功能",
  dialog_unavailable: "系统文件对话框不可用",
  file_write_failed: "写入文件失败",
  config_read_failed: "读取配置文件失败",
  config_write_failed: "写入配置文件失败",
  config_encode: "生成配置内容失败",
  not_a_library: "该文件夹不是 Shiori 素材库",
  library_exists: "该位置已有素材库，请直接打开",
  target_not_empty: "目标文件夹不为空，请选择空文件夹或新建子文件夹",
  parent_missing: "父目录不存在",
  invalid_path: "路径无效",
  is_directory: "路径指向文件夹",
  not_a_regular_file: "路径必须是常规文件",
  invalid_json: "文件不是合法的 JSON",
  invalid_config: "配置文件格式不正确",
  config_not_selected: "请先通过文件选择器选择要修改的 MCP 配置文件",
  runtime_mismatch: "已连接到另一个运行时目录",
  library_mismatch: "请求的库目录与正在运行的 Core 不一致",
  import_root_exists: "导入根已存在",
  source_changed: "源文件已变化",
  draft_expired: "导入草稿已过期",
  draft_already_committed: "导入草稿已提交",
  invalid_cursor: "分页游标无效或不匹配",
  invalid_to_revision: "目标修订不合法",
  batch_too_large: "批量条目过多",
  empty_batch: "批量不能为空",
  atomic_batch_aborted: "整体原子批次已中止",
  idempotency_key_reused_with_different_params: "幂等键已被不同参数使用",
  idempotency_key_not_supported: "该方法不接受幂等键",
  sequence_required: "需要指定序列",
  provider_missing: "缺少提供方",
  outside_schedule: "不在时间窗内",
  input_changed: "输入已变化",
  version_changed: "版本已变化",
  result_unknown: "结果未知",
  input_unavailable: "输入不可用",
  asset_purged: "资产已被物理清除",
  invalid_placement_path: "位置路径不合法",
  placement_conflict: "目标位置已被其他活跃资产占用",
  placement_changed: "位置已发生变化",
  field_not_allowed: "当前操作不允许该字段",
  grid_out_of_bounds: "网格槽位超出源图边界",
  not_allowed_in_single: "单图模式不能提供网格、帧列表或序列",
  not_allowed_in_grid: "网格模式不能提供显式帧列表",
  not_allowed_in_explicit: "显式帧模式不能提供网格或空槽键",
  not_allowed_in_files: "多文件模式不能提供网格或空槽键",
  empty_frames: "帧列表不能为空",
  unknown_frame_key: "引用了不存在的帧键",
  duplicate_empty_key: "空槽键重复",
  empty_frame_key: "帧键不能为空",
  duplicate_frame_key: "帧键重复",
  missing_frame_rect: "显式帧缺少矩形",
  invalid_frame_rect: "帧矩形不合法",
  frame_out_of_bounds: "帧矩形超出源文件边界",
  unknown_source_file: "引用了不存在的源文件角色或序号",
  invalid_source_size: "源尺寸不合法",
  invalid_trim: "裁边矩形不合法",
  trim_size_mismatch: "裁边尺寸与帧内容尺寸不一致",
  trim_out_of_bounds: "裁边超出未裁边帧范围",
  source_size_too_small: "源尺寸小于帧内容尺寸",
  pivot_out_of_bounds: "pivot 超出未裁边帧范围",
  invalid_fps: "FPS 不合法",
  timing_required: "序列必须提供 FPS 或逐帧时长之一",
  timing_conflict: "序列不能同时提供 FPS 与逐帧时长",
  frame_durations_length_mismatch: "逐帧时长数量与序列帧数不一致",
  invalid_frame_duration: "逐帧时长必须大于 0",
  source_outside_root: "源文件不在授权导入根内",
  root_not_authorized: "导入根已不再授权",
  draft_empty: "草稿为空，没有可提交的条目",
  upload_not_sealed: "上传会话尚未封存",
  upload_consumed: "上传会话已被使用",
  upload_expired: "上传会话已过期",
  upload_not_open: "上传会话不在可写状态",
  upload_offset_mismatch: "上传分块偏移不匹配",
  upload_file_too_large: "上传文件超过大小上限",
  upload_limit_exceeded: "上传会话超过文件数量或总大小上限",
  pixel_limit_exceeded: "源图像素超过解码上限",
  dimension_limit_exceeded: "源图边长超过解码上限",
  file_too_large: "源文件超过大小上限",
  upload_empty: "上传会话没有文件",
  upload_cancelled: "上传已取消",
  upload_file_changed: "源文件在上传过程中发生了变化",
  chunk_too_large: "上传分块超过大小上限",
  invalid_base64: "上传数据编码无效",
  no_files: "未找到可导入的素材文件",
  file_empty: "文件内容为空",
  file_changed: "文件在读取过程中发生了变化",
  not_a_file: "路径不是文件",
  directory_too_deep: "文件夹层级过深",
  invalid_relative_dir: "相对目录不合法",
  not_directory: "路径不是目录",
  not_writable: "路径不可写",
  not_readable: "路径不可读",
  target_exists: "目标路径已存在，不能覆盖",
  target_changed: "目标目录在导出期间发生变化",
  target_not_allowed: "导出目标不允许位于素材库或运行时目录内",
  target_outside_target_dir: "目标位于目标目录之外",
  parent_not_found: "父目录不存在",
  parent_not_directory: "父路径不是目录",
  symlink_not_allowed: "路径中不允许符号链接",
  output_verification_failed: "导出产物核对失败",
  unsupported_format: "文件格式或路径不受支持",
  sequence_not_available: "该版本没有序列",
  sequence_not_found: "序列不存在",
  empty_frame_keys: "帧键列表不能为空",
  item_frame_limit_exceeded: "单项帧数超过上限",
  output_count_limit_exceeded: "导出输出总数超过上限",
  output_file_too_large: "输出文件超过大小上限",
  export_total_bytes_limit_exceeded: "导出总字节超过上限",
  not_allowed_for_mode: "当前模式不允许该字段",
  delivery_not_delivered: "交付尚未完成",
  delivery_item_mismatch: "交付项与来源资产或版本不一致",
  approval_required: "需要人工审批",
  approval_pending_limit: "待审批请求数量已达上限",
  approval_pending: "审批尚未批准",
  approval_not_approved: "审批未处于已批准状态",
  approval_expired: "审批已过期",
  approval_preview_mismatch: "当前状态与审批时的预览不一致",
  approval_payload_mismatch: "请求参数与审批绑定的参数不一致",
  approval_already_decided: "审批已有相反决定",
  approval_not_pending: "审批不在待审批状态",
  approval_already_executed: "审批已执行",
  approval_not_required: "该操作不需要审批",
  action_not_executable: "该审批动作只能由请求者携带审批重试原请求",
  backup_destination_exists: "备份目标已存在",
  backup_invalid: "备份校验未通过",
  snapshot_sha256_mismatch: "备份快照摘要不一致",
  backup_schema_too_new: "备份 schema 高于当前支持版本",
  backup_inconsistent: "备份内容不一致",
  index_paused: "索引消费已暂停",
  stale_version: "版本已变化",
  item_failed: "导出项失败",
  target_mismatch: "目标目录与交付记录不一致",
  library_restored: "库已恢复",
};

export function reasonLabel(reason: string | undefined): string {
  return reason ? label(REASON_LABELS, reason) : "";
}

function detailString(error: ApiError, key: string): string | undefined {
  const value = error.details[key];
  return typeof value === "string" || typeof value === "number" ? String(value) : undefined;
}

function detailBool(error: ApiError, key: string): boolean {
  return error.details[key] === true;
}

function detailPairs(error: ApiError, keys: readonly string[]): string {
  const parts: string[] = [];
  for (const key of keys) {
    const value = detailString(error, key);
    if (value) parts.push(`${label(FIELD_LABELS, key)}：${value}`);
  }
  return parts.join("，");
}

/** Human-readable approval context included in explain/detail for approval rejections. */
function approvalText(error: ApiError): string {
  const approvalId = detailString(error, "approval_id");
  const expiresAt = detailString(error, "expires_at");
  if (approvalId) {
    return `审批 ${approvalId}${expiresAt ? `（有效期至 ${formatTime(expiresAt)}）` : ""}；请管理员在“待处理 > 审批”处理。`;
  }
  const unavailable = detailString(error, "approval_unavailable");
  if (unavailable === "max_pending") {
    return "待审批请求已达上限（max_pending），请管理员先处理已有审批后重试。";
  }
  if (detailBool(error, "approval_required")) {
    return "该操作需要人工审批，但 Core 未创建审批请求；请检查待审上限或稍后重试。";
  }
  return "";
}

function detailList(error: ApiError, key: string): string[] {
  const value = error.details[key];
  if (!Array.isArray(value)) return [];
  return value.map((item) => (typeof item === "string" ? item : JSON.stringify(item)));
}

/**
 * Plain-language explanation of a Core error plus the next step for a human.
 * The mapping only covers the stable codes and reasons of the contract; other
 * errors fall back to Core's own message.
 */
export function describeError(error: ApiError): { title: string; nextStep?: string } {
  const reason = errorReason(error);
  const field = detailString(error, "field");
  const fieldText = field ? `（字段：${label(FIELD_LABELS, field) || field}）` : "";
  const restartStopped = detailBool(error, "stopped");
  const logPath = detailString(error, "log_path");
  const libraryDir = detailString(error, "library_dir");
  const lifecyclePaths = [
    libraryDir ? `库目录：${libraryDir}` : "",
    logPath ? `日志：${logPath}` : "",
  ]
    .filter(Boolean)
    .join("；");
  if (isCapabilityMissing(error)) {
    return {
      title: "当前 Core 尚未提供该能力。",
      nextStep: "正在运行的 Core 版本没有这个方法，界面功能要等 Core 更新后才能使用。",
    };
  }
  switch (error.code) {
    case "invalid_request": {
      if (reason === "not_a_library") {
        return {
          title: "该文件夹不是 Shiori 素材库。",
          nextStep: "请选择包含 library.json 的素材库文件夹；如果要新建素材库，请选择一个空文件夹。",
        };
      }
      if (reason === "library_exists") {
        return {
          title: "该位置已有素材库，请直接打开。",
          nextStep: "请直接打开该素材库；如果要新建素材库，请换一个空文件夹。",
        };
      }
      if (reason === "target_not_empty") {
        return {
          title: "目标文件夹不为空，请选择空文件夹或新建子文件夹。",
          nextStep: "新建素材库需要空文件夹；请另选空目录，或在当前目录下新建子文件夹。",
        };
      }
      if (reason === "parent_missing") {
        return {
          title: `父目录不存在${fieldText}。`,
          nextStep: "请先创建上级文件夹，或检查路径是否拼写正确后重试。",
        };
      }
      if (reason === "unsupported_format") {
        return {
          title: "该文件格式或路径不受支持。",
          nextStep: "请确认文件带有扩展名且不是受保护的系统路径后重试。",
        };
      }
      if (reason === "upload_file_too_large") {
        return {
          title: "上传文件超过大小上限。",
          nextStep: "请压缩或拆分单个文件后重新上传。",
        };
      }
      if (reason === "upload_limit_exceeded") {
        return {
          title: "上传会话超过文件数量或总大小上限。",
          nextStep: "请减少单次上传的文件数量或总大小，分批导入。",
        };
      }
      if (reason === "pixel_limit_exceeded") {
        const sourceWidth = detailString(error, "source_width");
        const sourceHeight = detailString(error, "source_height");
        const maxPixels = detailString(error, "max_pixels");
        const previewWidth = detailString(error, "width");
        const previewHeight = detailString(error, "height");
        if (field === "source" && sourceWidth && sourceHeight && maxPixels) {
          return {
            title: `源图 ${sourceWidth}×${sourceHeight} 超过 ${maxPixels} 像素解码上限，当前条目无法预演或导入。`,
            nextStep: "请缩小源图或压缩后重新选择；单边不得超过 8192 像素，总像素不得超过 67,108,864。",
          };
        }
        if (field !== "source" && previewWidth && previewHeight) {
          return {
            title: `预览画布 ${previewWidth}×${previewHeight} 超过上限。`,
            nextStep: "请减少帧数、调整网格列数或缩小单帧尺寸后重试；源文件本身不受影响。",
          };
        }
        return {
          title: `${reasonLabel(reason)}，当前条目无法预演或导入。`,
          nextStep: "请在列表中移除该条目后继续导入其余素材，或缩小源图/压缩文件后重新选择。",
        };
      }
      if (reason === "dimension_limit_exceeded") {
        const sourceWidth = detailString(error, "source_width");
        const sourceHeight = detailString(error, "source_height");
        const maxDimension = detailString(error, "max_dimension");
        const previewWidth = detailString(error, "width");
        const previewHeight = detailString(error, "height");
        if (field === "source" && sourceWidth && sourceHeight) {
          return {
            title: `源图 ${sourceWidth}×${sourceHeight} 超过单边 ${maxDimension ?? "8192"} 像素解码上限，当前条目无法预演或导入。`,
            nextStep: "请缩小源图或压缩后重新选择。",
          };
        }
        if (field !== "source" && previewWidth && previewHeight) {
          return {
            title: `预览画布 ${previewWidth}×${previewHeight} 超过单边上限。`,
            nextStep: "请减少帧数、调整网格列数或缩小单帧尺寸后重试；源文件本身不受影响。",
          };
        }
        return {
          title: `${reasonLabel(reason)}，当前条目无法预演或导入。`,
          nextStep: "请在列表中移除该条目后继续导入其余素材，或缩小源图/压缩文件后重新选择。",
        };
      }
      if (reason === "file_too_large") {
        return {
          title: `${reasonLabel(reason)}，当前条目无法预演或导入。`,
          nextStep: "请在列表中移除该条目后继续导入其余素材，或缩小源图/压缩文件后重新选择。",
        };
      }
      if (reason === "invalid_json") {
        return {
          title: `文件不是合法的 JSON${fieldText}。`,
          nextStep: "请先修正该 JSON 文件（或备份后重建），再重试。",
        };
      }
      if (reason === "invalid_config") {
        return {
          title: `配置文件格式不正确${fieldText}。`,
          nextStep: "请确认配置根节点和 mcpServers 都是 JSON 对象后重试。",
        };
      }
      if (reason === "invalid_path" || reason === "is_directory" || reason === "not_a_regular_file") {
        return {
          title: `${reasonLabel(reason) || error.message}${fieldText}。`,
          nextStep: "请填写一个可读写的文件路径（不能是文件夹）后重试。",
        };
      }
      if (reason === "library_mismatch") {
        return {
          title: `请求的素材库目录与正在运行的 Core 不一致${fieldText}。`,
          nextStep: "请先断开当前连接，再打开目标素材库或重启 Core 到目标目录。",
        };
      }
      if (reason === "runtime_mismatch") {
        return {
          title: `已连接到另一个运行时目录${fieldText}。`,
          nextStep: "请先断开当前连接，或使用当前运行时目录重启 Core。",
        };
      }
      const nextStep =
        field === "library_dir"
          ? "请选择本机上的绝对路径（不要使用相对路径或 ~）；新建素材库时请选择空文件夹。"
          : field === "config_path"
            ? "请检查配置文件路径是否存在、上级目录是否可写后重试。"
            : "请修正输入后重试；具体限制以 Core 返回的信息为准。";
      return {
        title: `请求参数不合法${fieldText}：${reasonLabel(reason) || error.message}`,
        nextStep,
      };
    }
    case "unauthenticated":
      if (reason === "not_connected") {
        return { title: "尚未连接到 Core。", nextStep: "请先打开或启动一个素材库。" };
      }
      return {
        title: `管理令牌无效${reason ? `：${reasonLabel(reason)}` : ""}。`,
        nextStep: "运行时目录可能属于另一个 Core，或 admin.token 已变化；请重新连接。",
      };
    case "capability_required": {
      if (detailBool(error, "approval_required") || reason === "approval_required") {
        const approval = approvalText(error);
        return {
          title: `权限不足，需要人工审批提升档位${detailString(error, "required_tier") ? `（目标档位：${label(TIER_LABELS, detailString(error, "required_tier"))}）` : ""}。${approval}`,
          nextStep: "管理员在“待处理 > 审批”批准并执行提档后，请求会话重发原请求即可。",
        };
      }
      return {
        title: `权限不足${detailString(error, "required_tier") ? `，需要档位 ${label(TIER_LABELS, detailString(error, "required_tier"))}` : ""}。`,
        nextStep: "桌面窗口走管理员通道；若仍出现此错误，说明运行时目录不是当前库的运行时目录。",
      };
    }
    case "out_of_scope": {
      const approval = approvalText(error);
      if (reason === "approval_required") {
        return {
          title: `该操作需要人工审批${detailPairs(error, ["policy", "planned_changes", "threshold"]) ? `（${detailPairs(error, ["policy", "planned_changes", "threshold"])}）` : ""}。${approval}`,
          nextStep: "管理员批准后，请求者携带 approval_id 重发同一请求；审批只放行绑定的参数。",
        };
      }
      if (reason === "field_restricted") {
        const allowed = detailList(error, "allowed_kinds").map((k) => label(SOURCE_KIND_LABELS, k)).join("、") || "指定主体";
        return {
          title: `超出范围${fieldText}：${reasonLabel(reason) || error.message}${approval ? `。${approval}` : ""}`,
          nextStep: `该字段只允许 ${allowed} 或管理员通道写入${detailBool(error, "approval_required") || detailString(error, "approval_id") ? "；批准后重发绑定的单项请求。" : "。"}`,
        };
      }
      return {
        title: `超出范围${fieldText}：${reasonLabel(reason) || error.message}${approval ? `。${approval}` : ""}`,
        nextStep: approval ? "管理员处理后重试原请求。" : "请确认目标属于当前库且在允许的范围内。",
      };
    }
    case "not_found":
      if (reason === "asset_purged") {
        return { title: "资产已被物理清除。", nextStep: "已清除的资产不能恢复或修改。" };
      }
      if (reason === "sequence_not_found") {
        return { title: "指定的序列不存在。", nextStep: "请读取版本序列列表，使用存在的序列名或留空选择默认序列。" };
      }
      return {
        title: `目标不存在或不可见${detailString(error, "target_asset_id") ? "（关系指向的资产不存在）" : ""}。`,
        nextStep: "资源可能已被清除，或 ID 不属于当前库。",
      };
    case "stale_revision":
      return {
        title: "元数据修订已变化。",
        nextStep: "有人在你读取之后修改了该资产。请重新读取，在当前值的基础上重填后再提交。",
      };
    case "stale_version":
      return {
        title: "资产版本已变化。",
        nextStep: "内容或帧结构已被替换。请重新读取资产与预览后再操作。",
      };
    case "conflict":
      if (reason === "already_running") {
        const runningLibrary = detailString(error, "library_path");
        return {
          title: `该运行时目录已有 Core 在运行${runningLibrary ? `（库目录：${runningLibrary}）` : ""}。`,
          nextStep: "桌面不会重复启动第二个实例；请直接连接，或在“设置 > 系统与诊断”停止/重启现有 Core。",
        };
      }
      if (reason === "human_value_protected") {
        return {
          title: `人工值保护：${detailList(error, "fields").map((f) => label(FIELD_LABELS, f)).join("、") || "部分字段"}由人工或管理员写入。`,
          nextStep: "AI 会话不能改写这些字段；请改用“仅补缺失”模式，或由人工在桌面上修改。",
        };
      }
      if (reason === "asset_not_active") {
        return { title: "资产不在活跃状态。", nextStep: "资产可能已在回收站中，无法修改元数据。" };
      }
      if (reason === "atomic_batch_aborted") {
        return { title: "整体原子批次已中止，没有任何条目被写入。", nextStep: "请修正列出的失败项后重新提交。" };
      }
      if (reason === "derived_paused") {
        return { title: "派生处理已暂停，预览尚未生成。", nextStep: "在“设置 > 系统与诊断”恢复派生处理后重试。" };
      }
      if (reason === "approval_expired") {
        return { title: "审批已过期。", nextStep: "已过期审批不能批准、执行或撤销；请重新发起审批请求。" };
      }
      if (reason === "approval_pending") {
        return { title: "审批尚未批准。", nextStep: "请管理员先在“待处理 > 审批”批准该审批，再执行。" };
      }
      if (reason === "approval_not_approved") {
        const status = detailString(error, "status");
        return {
          title: `审批当前状态不允许此操作${status ? `（${label(APPROVAL_STATUS_LABELS, status)}）` : ""}。`,
          nextStep: "只有未过期且状态为“已批准”的审批才能执行；待审批请先批准，已拒绝/撤销/已执行需重新发起。",
        };
      }
      if (reason === "approval_preview_mismatch") {
        return {
          title: "当前状态与审批时的预览摘要不一致。",
          nextStep: "审批保持已批准但不会执行；请核对资源变化，撤销该审批后重新发起或重新审批。",
        };
      }
      if (reason === "approval_payload_mismatch") {
        return {
          title: "请求参数与审批绑定的参数不一致。",
          nextStep: "审批只放行绑定的动作与参数；请使用完全一致的单项/批量请求携带 approval_id 重发。",
        };
      }
      if (reason === "approval_already_decided") {
        const status = detailString(error, "status");
        return {
          title: `审批已有决定${status ? `（${label(APPROVAL_STATUS_LABELS, status)}）` : ""}，不能改为相反决定。`,
          nextStep: "如需改变结果，请先撤销或重新发起审批请求。",
        };
      }
      if (reason === "approval_not_pending" || reason === "approval_already_executed") {
        return {
          title: reasonLabel(reason) || error.message,
          nextStep: "请刷新审批状态；已执行、已撤销或已拒绝的审批不能重复决定或执行。",
        };
      }
      if (reason === "approval_pending_limit") {
        return {
          title: `待审批请求已达上限${detailString(error, "max_pending") ? `（${detailString(error, "max_pending")}）` : ""}。`,
          nextStep: "请管理员在“待处理 > 审批”处理已有审批后重试。",
        };
      }
      if (reason === "target_exists" || reason === "target_changed") {
        return {
          title: reasonLabel(reason) || error.message,
          nextStep: "请更换目标目录或相对子目录后重试；Core 不会覆盖既有目标。",
        };
      }
      if (reason === "delivery_not_delivered") {
        return { title: "来源交付尚未完成。", nextStep: "等待交付状态变为“已交付”后再另存或关联该交付。" };
      }
      if (reason === "index_paused") {
        return { title: "索引消费已暂停，无法重建索引。", nextStep: "请先在“设置 > 系统与诊断”恢复索引消费，再执行索引重建。" };
      }
      if (reason === "placement_conflict") {
        return { title: "目标位置已被其他活跃资产占用。", nextStep: "请换一个路径，或先移动占用该位置的资产后重试。" };
      }
      if (reason === "placement_changed") {
        return { title: "位置已被其他操作修改。", nextStep: "请刷新资产后基于当前位置重新提交移动或恢复。" };
      }
      return {
        title: `状态冲突${reason ? `：${reasonLabel(reason)}` : ""}。`,
        nextStep: "请刷新后查看当前状态再决定下一步。",
      };
    case "unsupported_type":
      return { title: "资产类型或格式不支持该操作。", nextStep: "当前运行时只支持静态图与帧序列。" };
    case "rate_limited":
      return {
        title: `超出配额${detailString(error, "limit") ? `（${detailString(error, "limit")}）` : ""}。`,
        nextStep: `可在 ${detailString(error, "retry_after_ms") ?? "稍后"} 毫秒后重试。`,
      };
    case "job_failed":
      return { title: `任务失败${reason ? `：${reasonLabel(reason)}` : ""}。`, nextStep: "在“待处理 > 任务”查看逐项结果。" };
    case "internal":
      if (reason === "lifecycle_unavailable") {
        return {
          title: "当前运行方式不支持启动或停止 Core。",
          nextStep: "启动/停止独立 Core 仅在桌面应用可用；浏览器联调请在终端使用 shiori core start/stop。",
        };
      }
      if (reason === "binary_not_found") {
        const expected =
          detailString(error, "expected_path") ?? detailString(error, "configured_path");
        return {
          title: `${restartStopped ? "旧 Core 已停止，但" : ""}找不到独立的 shiori-core 可执行文件。`,
          nextStep: `${expected ? `期望位置：${expected}。` : ""}请将 shiori-core（Windows 为 shiori-core.exe）放在桌面可执行文件同目录，或开发态设置 SHIORI_CORE_BIN 后重试。`,
        };
      }
      if (reason === "mcp_binary_not_found") {
        return {
          title: "找不到独立的 shiori-mcp 可执行文件。",
          nextStep: "请将 shiori-mcp（Windows 为 shiori-mcp.exe）放在桌面可执行文件同目录，或设置 SHIORI_MCP_BIN 后重试。",
        };
      }
      if (reason?.startsWith("mcp_http_")) {
        return {
          title: reasonLabel(reason) || error.message,
          nextStep: "请确认 Core 正在运行、本机回环端口可用，然后重试启动或刷新本地 HTTP MCP 服务。",
        };
      }
      if (reason === "start_failed") {
        return {
          title: `${restartStopped ? "旧 Core 已停止，但" : ""}无法启动 shiori-core 进程。`,
          nextStep: `请检查可执行文件路径与权限${lifecyclePaths ? `（${lifecyclePaths}）` : ""}。`,
        };
      }
      if (reason === "start_exited") {
        const exitCode = detailString(error, "exit_code");
        const hint =
          exitCode === "3"
            ? "库目录已被其他 Core 占用，请先停止其他实例"
            : exitCode === "4"
              ? "库 schema 高于当前 Core 支持版本"
              : exitCode === "5"
                ? "目录或文件权限不足"
                : exitCode === "6"
                  ? "运行时目录不可用或 I/O 错误"
                  : "请检查 Core 日志";
        return {
          title: `${restartStopped ? "旧 Core 已停止，但" : ""}Core 在就绪前退出${exitCode ? `（退出码 ${exitCode}）` : ""}。`,
          nextStep: `${hint}${logPath ? `；日志：${logPath}` : ""}${libraryDir ? `；库目录：${libraryDir}` : ""}。`,
        };
      }
      if (reason === "start_timeout") {
        return {
          title: `${restartStopped ? "旧 Core 已停止，但" : ""}等待 Core 启动超时。`,
          nextStep: `请检查日志${logPath ? `（${logPath}）` : ""}${libraryDir ? `与库目录 ${libraryDir}` : ""}；Core 可能被其他实例占用或迁移耗时较长。`,
        };
      }
      if (reason === "shutdown_timeout") {
        return {
          title: "等待 Core 停止超时。",
          nextStep: "Core 已收到停止请求但端点仍未消失；请稍后重试、查看 core.log，或确认是否有请求尚未结束。",
        };
      }
      if (reason === "dialog_unavailable") {
        return {
          title: "无法打开系统文件对话框。",
          nextStep: "请直接在路径输入框中填写或粘贴路径，然后重试。",
        };
      }
      if (reason === "desktop_unavailable") {
        return {
          title: "当前环境不支持该桌面功能。",
          nextStep: "请在 Shiori 桌面应用中使用此功能。",
        };
      }
      if (reason === "file_write_failed") {
        return {
          title: "写入文件失败。",
          nextStep: "请检查目标位置是否可写、磁盘空间是否充足，或换一个位置重试。",
        };
      }
      if (reason === "config_read_failed") {
        return {
          title: "读取配置文件失败。",
          nextStep: "请检查文件是否存在且可读，然后重试。",
        };
      }
      if (reason === "config_write_failed" || reason === "config_encode") {
        return {
          title: "写入配置文件失败。",
          nextStep: "请检查配置文件是否可写，或手动复制配置内容后重试。",
        };
      }
      if (reason === "not_connected") {
        return {
          title: "尚未连接到 Core。",
          nextStep: "请先在欢迎页打开或新建素材库。",
        };
      }
      if (reason === "transport_error") {
        return {
          title: "无法连接 Core。",
          nextStep: "请确认 Core 仍在运行，且运行时目录正确（可用 `shiori core status` 检查）。",
        };
      }
      return {
        title: `Core 内部错误${detailString(error, "incident_id") ? `（事故标识 ${detailString(error, "incident_id")}）` : ""}。`,
        nextStep: "请勿盲目重试；可带上事故标识查看审计或日志。",
      };
    default:
      return { title: error.message, nextStep: reason ? reasonLabel(reason) : undefined };
  }
}

export function errorSummary(error: ApiError): string {
  return `[${error.code}${errorReason(error) ? ` / ${errorReason(error)}` : ""}] ${error.message}`;
}
