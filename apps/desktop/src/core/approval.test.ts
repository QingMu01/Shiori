import assert from "node:assert/strict";
import { test } from "node:test";

import {
  approvalPolicyDirty,
  approvalPolicyFormFrom,
  buildApprovalPolicyPatch,
  canDecideApproval,
  canExecuteApproval,
  canRevokeApproval,
  isExecutableApprovalAction,
} from "./approval.ts";
import type { ApprovalPolicy } from "./types.ts";

const policy: ApprovalPolicy = {
  bulk_delete_threshold: 10,
  approval_ttl_seconds: 3600,
  restricted_field_approval: true,
  max_pending_per_session: 20,
};

test("executable approval actions are exactly the admin-executed actions", () => {
  assert.equal(isExecutableApprovalAction("session.set_tier"), true);
  assert.equal(isExecutableApprovalAction("session.grant_output_root"), true);
  assert.equal(isExecutableApprovalAction("session.revoke_output_root"), true);
  assert.equal(isExecutableApprovalAction("output_root.add"), true);
  assert.equal(isExecutableApprovalAction("output_root.remove"), true);
  assert.equal(isExecutableApprovalAction("admin.retention.purge"), true);
  assert.equal(isExecutableApprovalAction("assets.trash"), false);
  assert.equal(isExecutableApprovalAction("assets.update_metadata"), false);
  assert.equal(isExecutableApprovalAction("assets.revert_metadata"), false);
});

test("approval actions follow the contract state machine", () => {
  assert.equal(canDecideApproval("pending"), true);
  for (const status of ["approved", "denied", "expired", "revoked", "consumed"]) {
    assert.equal(canDecideApproval(status), false, status);
  }
  assert.equal(canExecuteApproval("approved", "session.grant_output_root"), true);
  assert.equal(canExecuteApproval("pending", "session.grant_output_root"), false);
  assert.equal(canExecuteApproval("approved", "assets.trash"), false);
  assert.equal(canRevokeApproval("pending"), true);
  assert.equal(canRevokeApproval("approved"), true);
  for (const status of ["denied", "expired", "revoked", "consumed"]) {
    assert.equal(canRevokeApproval(status), false, status);
  }
});

test("an unchanged approval policy form produces an empty patch", () => {
  const form = approvalPolicyFormFrom(policy);
  assert.equal(approvalPolicyDirty(form, policy), false);
  assert.deepEqual(buildApprovalPolicyPatch(form, policy), { params: {} });
});

test("only changed approval policy fields are sent", () => {
  const form = { ...approvalPolicyFormFrom(policy), bulk_delete_threshold: "25", restricted_field_approval: false };
  assert.equal(approvalPolicyDirty(form, policy), true);
  assert.deepEqual(buildApprovalPolicyPatch(form, policy), {
    params: { bulk_delete_threshold: 25, restricted_field_approval: false },
  });
});

test("approval policy ranges are checked before sending", () => {
  const invalidType = { ...approvalPolicyFormFrom(policy), approval_ttl_seconds: "1h" };
  assert.deepEqual(buildApprovalPolicyPatch(invalidType, policy).error, {
    field: "approval_ttl_seconds",
    reason: "invalid_type",
    message: "审批有效期必须是整数",
  });
  const outOfRange = { ...approvalPolicyFormFrom(policy), bulk_delete_threshold: "1001" };
  assert.equal(buildApprovalPolicyPatch(outOfRange, policy).error?.reason, "out_of_range");
  const zeroPending = { ...approvalPolicyFormFrom(policy), max_pending_per_session: "0" };
  assert.equal(buildApprovalPolicyPatch(zeroPending, policy).error?.field, "max_pending_per_session");
  assert.equal(buildApprovalPolicyPatch(zeroPending, policy).error?.reason, "out_of_range");
});
