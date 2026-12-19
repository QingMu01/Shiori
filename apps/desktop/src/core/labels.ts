/** Chinese labels for Core's stable snake_case names; unknown values pass through. */

import type { ApiError } from "./types.ts";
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
};

export const TIER_LABELS: LabelMap = {
  read_only: "只读",
  metadata_write: "可写元数据",
  full_content_write: "可写内容",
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
};

export const FRAME_MODE_LABELS: LabelMap = {
  single: "单图",
  grid: "规则网格",
  explicit: "显式帧",
  files: "多文件",
};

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
  "asset.trashed": "移入回收站",
  "asset.restored": "从回收站恢复",
  "asset.purged": "物理清除",
  "collection.created": "集合创建",
  "collection.updated": "集合更新",
  "collection.deleted": "集合删除",
  "job.updated": "任务状态",
  "session.changed": "会话变更",
};

const REASON_LABELS: LabelMap = {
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
};

export function reasonLabel(reason: string | undefined): string {
  return reason ? label(REASON_LABELS, reason) : "";
}

function detailString(error: ApiError, key: string): string | undefined {
  const value = error.details[key];
  return typeof value === "string" || typeof value === "number" ? String(value) : undefined;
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
  if (isCapabilityMissing(error)) {
    return {
      title: "当前 Core 尚未提供该能力。",
      nextStep: "正在运行的 Core 版本没有这个方法，界面功能要等 Core 更新后才能使用。",
    };
  }
  switch (error.code) {
    case "invalid_request":
      return {
        title: `请求参数不合法${fieldText}：${reasonLabel(reason) || error.message}`,
        nextStep: "请修正输入后重试；具体限制以 Core 返回的信息为准。",
      };
    case "unauthenticated":
      if (reason === "not_connected") {
        return { title: "尚未连接到 Core。", nextStep: "请先在连接页连接到一个运行中的 Core。" };
      }
      return {
        title: `管理令牌无效${reason ? `：${reasonLabel(reason)}` : ""}。`,
        nextStep: "运行时目录可能属于另一个 Core，或 admin.token 已变化；请重新连接。",
      };
    case "capability_required":
      return {
        title: `权限不足${detailString(error, "required_tier") ? `，需要档位 ${label(TIER_LABELS, detailString(error, "required_tier"))}` : ""}。`,
        nextStep: "桌面窗口走管理员通道；若仍出现此错误，说明运行时目录不是当前库的运行时目录。",
      };
    case "out_of_scope":
      return {
        title: `超出范围${fieldText}：${reasonLabel(reason) || error.message}`,
        nextStep:
          reason === "field_restricted"
            ? `该字段只允许 ${detailList(error, "allowed_kinds").map((k) => label(SOURCE_KIND_LABELS, k)).join("、") || "指定主体"} 或管理员通道写入。`
            : "请确认目标属于当前库且在允许的范围内。",
      };
    case "not_found":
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
        return { title: "派生处理已暂停，预览尚未生成。", nextStep: "在“状态”页恢复派生处理后重试。" };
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
      return { title: `任务失败${reason ? `：${reasonLabel(reason)}` : ""}。`, nextStep: "在“任务”页查看逐项结果。" };
    case "internal":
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
