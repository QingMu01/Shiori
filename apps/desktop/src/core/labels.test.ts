import assert from "node:assert/strict";
import { test } from "node:test";

import {
  APPROVAL_ACTION_LABELS,
  APPROVAL_STATUS_LABELS,
  BACKUP_ISSUE_LABELS,
  DELIVERY_STATUS_LABELS,
  EVENT_LABELS,
  JOB_KIND_LABELS,
  describeError,
  label,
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
