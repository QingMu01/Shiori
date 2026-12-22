import assert from "node:assert/strict";
import { test } from "node:test";

import {
  APPROVAL_ACTION_LABELS,
  APPROVAL_STATUS_LABELS,
  BACKUP_ISSUE_LABELS,
  DELIVERY_STATUS_LABELS,
  EVENT_LABELS,
  JOB_KIND_LABELS,
  TIER_DESCRIPTIONS,
  TIER_LABELS,
  AGENT_GROUP_STATUS_LABELS,
  SETTINGS_SECTION_LABELS,
  describeError,
  label,
  reasonLabel,
} from "./labels.ts";
import { makeError } from "./transport.ts";

test("stage 3.2 enums have Chinese labels and unknown values pass through", () => {
  assert.equal(label(JOB_KIND_LABELS, "export_assets"), "受控导出");
  assert.equal(label(JOB_KIND_LABELS, "save_as"), "另存为新资产");
  assert.equal(label(DELIVERY_STATUS_LABELS, "delivered"), "已交付");
  assert.equal(label(APPROVAL_STATUS_LABELS, "consumed"), "已执行");
  assert.equal(label(APPROVAL_ACTION_LABELS, "session.grant_output_root"), "授予输出根");
  assert.equal(label(BACKUP_ISSUE_LABELS, "blob_sha256_mismatch"), "Blob 摘要不一致");
  assert.equal(label(EVENT_LABELS, "approval.executed"), "审批已执行");
  assert.equal(label(EVENT_LABELS, "some.future_event"), "some.future_event");
});

test("output root not granted explains the auto approval request", () => {
  const error = makeError("out_of_scope", "output root not granted", {
    reason: "output_root_not_granted",
    approval_required: true,
    approval_action: "session.grant_output_root",
    approval_id: "appr-1",
    expires_at: "2026-12-19T12:00:00Z",
  });
  const described = describeError(error);
  assert.match(described.title, /会话未授权该输出根/);
  assert.match(described.title, /appr-1/);
  assert.match(described.nextStep ?? "", /批准/);
});

test("batch delete approval_required explains the approval ID and policy", () => {
  const error = makeError("out_of_scope", "approval required", {
    reason: "approval_required",
    policy: "bulk_delete_threshold",
    threshold: 10,
    planned_changes: 12,
    approval_action: "assets.trash",
    approval_id: "appr-2",
    expires_at: "2026-12-19T12:00:00Z",
  });
  const described = describeError(error);
  assert.match(described.title, /人工审批/);
  assert.match(described.title, /appr-2/);
  assert.match(described.nextStep ?? "", /approval_id/);
});

test("tier-upgrade approval_required stays on capability_required", () => {
  const error = makeError("capability_required", "full_content_write capability required", {
    reason: "approval_required",
    required_tier: "full_content_write",
    present_tier: "read_only",
    approval_required: true,
    approval_action: "session.set_tier",
    approval_id: "appr-3",
    expires_at: "2026-12-19T12:00:00Z",
  });
  const described = describeError(error);
  assert.match(described.title, /人工审批提升档位/);
  assert.match(described.title, /appr-3/);
});

test("approval conflict reasons have distinct explanations", () => {
  const cases: [string, RegExp][] = [
    ["approval_pending", /尚未批准/],
    ["approval_not_approved", /当前状态不允许/],
    ["approval_expired", /已过期/],
    ["approval_preview_mismatch", /预览摘要不一致/],
    ["approval_payload_mismatch", /参数.*不一致/],
    ["approval_already_decided", /相反决定/],
    ["approval_pending_limit", /上限/],
    ["approval_not_pending", /不在待审批状态/],
    ["approval_already_executed", /已执行/],
  ];
  for (const [reason, pattern] of cases) {
    const described = describeError(makeError("conflict", "conflict", { reason, status: "pending" }));
    assert.match(described.title, pattern, reason);
  }
});

test("approval pending limit and unavailable details are mentioned", () => {
  const limit = describeError(
    makeError("conflict", "too many pending", { reason: "approval_pending_limit", max_pending: 20 }),
  );
  assert.match(limit.title, /20/);
  const unavailable = describeError(
    makeError("out_of_scope", "field restricted", {
      reason: "field_restricted",
      field: "notes",
      allowed_kinds: ["human"],
      approval_required: true,
      approval_unavailable: "max_pending",
    }),
  );
  assert.match(unavailable.title, /max_pending/);
});

test("Core lifecycle errors explain the failure and log hints", () => {
  const alreadyRunning = describeError(
    makeError("conflict", "already running", {
      reason: "already_running",
      library_path: "/srv/shiori/library",
      runtime_dir: "/run/user/1000/shiori",
    }),
  );
  assert.match(alreadyRunning.title, /已有 Core 在运行/);
  assert.match(alreadyRunning.title, /\/srv\/shiori\/library/);
  assert.match(alreadyRunning.nextStep ?? "", /停止|重启/);

  const missingBinary = describeError(
    makeError("internal", "binary missing", {
      reason: "binary_not_found",
      expected_path: "/opt/shiori/shiori-core",
    }),
  );
  assert.match(missingBinary.title, /找不到独立的 shiori-core/);
  assert.match(missingBinary.nextStep ?? "", /\/opt\/shiori\/shiori-core/);

  const exited = describeError(
    makeError("internal", "core exited", {
      reason: "start_exited",
      exit_code: 3,
      stopped: true,
      library_dir: "/srv/shiori/library",
      log_path: "/run/user/1000/shiori/core.log",
    }),
  );
  assert.match(exited.title, /旧 Core 已停止/);
  assert.match(exited.title, /退出码 3/);
  assert.match(exited.nextStep ?? "", /core\.log/);
  assert.match(exited.nextStep ?? "", /\/srv\/shiori\/library/);

  const timeout = describeError(
    makeError("internal", "timeout", {
      reason: "start_timeout",
      log_path: "/run/user/1000/shiori/core.log",
    }),
  );
  assert.match(timeout.title, /等待 Core 启动超时/);
  assert.match(timeout.nextStep ?? "", /core\.log/);

  const shutdown = describeError(makeError("internal", "shutdown timeout", { reason: "shutdown_timeout" }));
  assert.match(shutdown.title, /等待 Core 停止超时/);

  const unavailable = describeError(
    makeError("internal", "not available", { reason: "lifecycle_unavailable" }),
  );
  assert.match(unavailable.title, /不支持启动或停止 Core/);

  const invalid = describeError(
    makeError("invalid_request", "not absolute", {
      field: "library_dir",
      reason: "not_absolute",
    }),
  );
  assert.match(invalid.title, /库目录/);
  assert.match(invalid.title, /绝对路径/);
});

test("ordinary tier labels and 0.2.0 section/status labels are Chinese", () => {
  assert.equal(label(TIER_LABELS, "read_only"), "只读");
  assert.equal(label(TIER_LABELS, "metadata_write"), "可整理元数据");
  assert.equal(label(TIER_LABELS, "full_content_write"), "可改内容");
  assert.equal(TIER_DESCRIPTIONS.full_content_write.length > 0, true);
  assert.equal(label(AGENT_GROUP_STATUS_LABELS, "waiting"), "等待首次连接");
  assert.equal(label(AGENT_GROUP_STATUS_LABELS, "connected"), "已连接");
  assert.equal(label(AGENT_GROUP_STATUS_LABELS, "inactive"), "未连接");
  assert.equal(label(AGENT_GROUP_STATUS_LABELS, "unnamed"), "未命名连接");
  assert.equal(label(SETTINGS_SECTION_LABELS, "ai"), "AI 与分析");
  assert.equal(label(SETTINGS_SECTION_LABELS, "delivery"), "导出与交付");
  assert.equal(label(SETTINGS_SECTION_LABELS, "backup"), "数据与备份");
  assert.equal(label(SETTINGS_SECTION_LABELS, "rules"), "高级规则与权限");
  assert.equal(label(SETTINGS_SECTION_LABELS, "diagnostics"), "系统与诊断");
});

test("bridge and library reasons explain the problem and next step", () => {
  assert.equal(reasonLabel("not_a_library"), "该文件夹不是 Shiori 素材库");
  assert.equal(reasonLabel("library_exists"), "该位置已有素材库，请直接打开");
  assert.equal(reasonLabel("target_not_empty"), "目标文件夹不为空，请选择空文件夹或新建子文件夹");
  assert.equal(reasonLabel("parent_missing"), "父目录不存在");
  assert.equal(reasonLabel("unsupported_format"), "仅支持 PNG 图片");
  assert.equal(reasonLabel("invalid_json"), "文件不是合法的 JSON");
  assert.equal(reasonLabel("invalid_config"), "配置文件格式不正确");
  assert.equal(reasonLabel("dialog_unavailable"), "系统文件对话框不可用");
  const cases: [string, RegExp, RegExp][] = [
    ["not_a_library", /该文件夹不是 Shiori 素材库/, /素材库|空文件夹/],
    ["library_exists", /该位置已有素材库，请直接打开/, /直接打开|空文件夹/],
    ["target_not_empty", /目标文件夹不为空，请选择空文件夹或新建子文件夹/, /空文件夹|子文件夹/],
    ["parent_missing", /父目录不存在/, /创建|检查/],
    ["unsupported_format", /仅支持 PNG 图片/, /PNG|png/],
    ["upload_file_too_large", /上传文件超过大小上限/, /压缩|拆分/],
    ["upload_limit_exceeded", /上传会话超过文件数量或总大小上限/, /减少|分批/],
    ["invalid_json", /文件不是合法的 JSON/, /修正|备份/],
    ["invalid_config", /配置文件格式不正确/, /JSON|mcpServers/],
  ];
  for (const [reason, title, nextStep] of cases) {
    const described = describeError(makeError("invalid_request", "request failed", { reason, field: "library_dir" }));
    assert.match(described.title, title, reason);
    assert.match(described.nextStep ?? "", nextStep, reason);
  }

  const missingParent = describeError(
    makeError("invalid_request", "parent missing", { reason: "parent_missing", field: "config_path" }),
  );
  assert.match(missingParent.title, /配置文件路径/);

  const dialog = describeError(makeError("internal", "dialog failed", { reason: "dialog_unavailable" }));
  assert.match(dialog.title, /系统文件对话框/);
  assert.match(dialog.nextStep ?? "", /路径输入框|填写|粘贴/);

  const desktop = describeError(makeError("internal", "desktop only", { reason: "desktop_unavailable" }));
  assert.match(desktop.title, /当前环境不支持该桌面功能/);
  assert.match(desktop.nextStep ?? "", /桌面应用/);

  const fileWrite = describeError(makeError("internal", "write failed", { reason: "file_write_failed" }));
  assert.match(fileWrite.title, /写入文件失败/);
  assert.match(fileWrite.nextStep ?? "", /可写|空间|位置/);

  const configWrite = describeError(makeError("internal", "write config failed", { reason: "config_write_failed" }));
  assert.match(configWrite.title, /写入配置文件失败/);
  assert.match(configWrite.nextStep ?? "", /可写|手动/);

  const disconnected = describeError(
    makeError("unauthenticated", "not connected to a Core runtime", { reason: "not_connected" }),
  );
  assert.match(disconnected.title, /尚未连接到 Core/);
  assert.match(disconnected.nextStep ?? "", /打开|新建素材库/);
});

test("cross-page guidance points at the new navigation locations", () => {
  const approval = describeError(
    makeError("out_of_scope", "output root not granted", {
      reason: "output_root_not_granted",
      approval_id: "appr-1",
    }),
  );
  assert.match(approval.title, /待处理 > 审批/);
  const noApproval = describeError(
    makeError("out_of_scope", "output root not granted", { reason: "output_root_not_granted" }),
  );
  assert.match(noApproval.nextStep ?? "", /智能体/);
  const unauthorized = describeError(
    makeError("out_of_scope", "output root not authorized", { reason: "output_root_not_authorized" }),
  );
  assert.match(unauthorized.nextStep ?? "", /设置 > 导出与交付/);
  const alreadyRunning = describeError(
    makeError("conflict", "already running", { reason: "already_running" }),
  );
  assert.match(alreadyRunning.nextStep ?? "", /设置 > 系统与诊断/);
  const pending = describeError(
    makeError("conflict", "approval pending", { reason: "approval_pending" }),
  );
  assert.match(pending.nextStep ?? "", /待处理 > 审批/);
  const failed = describeError(makeError("job_failed", "job failed", {}));
  assert.match(failed.nextStep ?? "", /待处理 > 任务/);
});
