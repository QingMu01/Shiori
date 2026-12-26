import assert from "node:assert/strict";
import { test } from "node:test";

import { presentApproval } from "./approvalPresentation.ts";
import type { ApprovalView, JsonObject, SessionInfo } from "../types/index.ts";

function approval(action: string, params: JsonObject, overrides: Partial<ApprovalView> = {}): ApprovalView {
  return {
    approval_id: "appr-1",
    action,
    status: "pending",
    requester: { kind: "ai", principal_id: "agent-helper", session_id: "sess-1" },
    params,
    payload_digest: "payload",
    preview_digest: "preview",
    created_at: "2026-12-20T00:00:00Z",
    expires_at: "2026-12-20T01:00:00Z",
    ...overrides,
  };
}

const session: SessionInfo = {
  session_id: "sess-1",
  principal: { kind: "ai", id: "agent-helper", display_name: "素材助手" },
  adapter: "mcp",
  client_name: "DSH",
  tier: "read_only",
  scope: { library_id: "lib-1" },
  status: "active",
  created_at: "2026-12-20T00:00:00Z",
  expires_at: "2027-12-20T00:00:00Z",
  quota: {},
};

const context = {
  sessions: [session],
  assets: {
    "asset-a": { title: "主角行走" },
    "asset-b": { title: "特效爆发" },
  },
};

test("session tier upgrades show target agent and ordinary tier label", () => {
  const result = presentApproval(
    approval("session.set_tier", { session_id: "sess-1", tier: "full_content_write" }),
    context,
  );
  assert.equal(result.title, "将「素材助手」的权限改为「可改内容」");
  assert.equal(result.requesterLabel, "AI 智能体「素材助手」");
  assert.equal(result.actionLabel, "提升会话档位");
  assert.equal(result.executeMode, "admin");
  assert.equal(result.approveLabel, "批准并执行");
  assert.equal(result.danger, false);
  assert.ok(result.facts.includes("当前权限：只读"));
  assert.ok(result.facts.includes("目标权限：可改内容"));
  assert.equal(/full_content_write|read_only/.test(result.title + result.summary), false);
});

test("retention purge is destructive, counted and includes sample titles", () => {
  const result = presentApproval(
    approval("admin.retention.purge", {
      items: [{ asset_id: "asset-a" }, { asset_id: "asset-b" }, { asset_id: "asset-c" }],
    }),
    context,
  );
  assert.equal(result.title, "提前永久清除 3 个回收站素材");
  assert.match(result.summary, /主角行走/);
  assert.match(result.summary, /特效爆发/);
  assert.match(result.summary, /素材/);
  assert.equal(result.danger, true);
  assert.equal(result.executeMode, "admin");
  assert.equal(result.approveLabel, "批准并执行");
  assert.ok(result.facts.includes("涉及素材：3 个"));
});

test("assets.trash is requester-retry and lists count plus sample names", () => {
  const result = presentApproval(
    approval("assets.trash", { items: [{ asset_id: "asset-a" }, { asset_id: "asset-b" }] }),
    context,
  );
  assert.equal(result.title, "将 2 个素材移入回收站");
  assert.match(result.summary, /AI 重新发起/);
  assert.match(result.summary, /主角行走、特效爆发/);
  assert.equal(result.executeMode, "requester");
  assert.equal(result.approveLabel, "批准，等待 AI 重试");
  assert.equal(result.danger, true);
});

test("metadata update and revert name the asset and human fields", () => {
  const update = presentApproval(
    approval("assets.update_metadata", {
      items: [
        {
          asset_id: "asset-a",
          expected_metadata_revision: 3,
          patch: { tags_add: ["行走"], notes: "待复核" },
        },
      ],
    }),
    context,
  );
  assert.equal(update.title, "修改素材「主角行走」的标签、备注");
  assert.equal(update.executeMode, "requester");
  assert.match(update.summary, /AI 重新发起/);
  assert.ok(update.facts.includes("涉及字段：标签、备注"));
  assert.equal(/tags_add|notes/.test(update.title + update.summary), false);

  const revert = presentApproval(
    approval("assets.revert_metadata", {
      items: [{ asset_id: "asset-a", expected_metadata_revision: 4, to_revision: 2, fields: ["title", "notes"] }],
    }),
    context,
  );
  assert.equal(revert.title, "将素材「主角行走」的标题、备注回退到修订 2");
  assert.equal(revert.executeMode, "requester");
  assert.ok(revert.facts.includes("目标修订：2"));
  assert.ok(revert.facts.includes("涉及字段：标题、备注"));
});

test("missing context falls back to readable ids without raw enum values", () => {
  const tier = presentApproval(approval("session.set_tier", { session_id: "sess-1", tier: "metadata_write" }));
  assert.equal(tier.title, "将「会话 sess-1」的权限改为「可整理元数据」");
  assert.ok(tier.facts.includes("目标智能体：会话 sess-1"));

  const trash = presentApproval(approval("assets.trash", { items: [{ asset_id: "asset-very-long-identifier" }] }));
  assert.equal(trash.title, "将素材「素材 asset-ve…」移入回收站");
  assert.equal(/asset_very_long|session\.set_tier/.test(trash.title + trash.summary), false);

  const update = presentApproval(approval("assets.update_metadata", { items: [{ asset_id: "asset-a", patch: { title: "x" } }] }));
  assert.equal(update.title, "修改素材「素材 asset-a」的标题");
});

test("requester labels distinguish admin, human and unknown kinds", () => {
  const admin = presentApproval(
    approval("session.set_tier", { session_id: "sess-1", tier: "metadata_write" }, { requester: { kind: "admin", principal_id: "admin" } }),
  );
  assert.equal(admin.requesterLabel, "管理员");
  const human = presentApproval(
    approval("assets.trash", { items: [] }, { requester: { kind: "human", principal_id: "alice" } }),
  );
  assert.equal(human.requesterLabel, "人类用户「alice」");
  assert.match(human.title, /将素材移入回收站/);
});

test("unknown actions stay understandable and use requester mode", () => {
  const result = presentApproval(approval("future.custom_action", {}));
  assert.equal(result.actionLabel, "未知操作");
  assert.equal(result.title, "未知审批请求");
  assert.match(result.summary, /技术详情/);
  assert.equal(result.executeMode, "requester");
  assert.equal(result.approveLabel, "批准，等待 AI 重试");
  assert.equal(/future\.custom_action/.test(result.title + result.summary + result.facts.join("")), false);
});
