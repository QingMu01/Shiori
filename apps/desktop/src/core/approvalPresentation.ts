/**
 * Turns an approval's action and bound parameters into human-readable copy.
 * Core owns the action allow-list, policy checks and execution; this module
 * only decides labels, execution mode and which high-level facts to show.
 */

import { isExecutableApprovalAction } from "./approval.ts";
import { shortId } from "./format.ts";
import {
  APPROVAL_ACTION_LABELS,
  FIELD_LABELS,
  TIER_LABELS,
  label,
} from "./labels.ts";
import type {
  ApprovalView,
  JsonObject,
  OutputRootInfo,
  SessionInfo,
} from "./types.ts";

export interface ApprovalPresentationContext {
  sessions?: readonly SessionInfo[];
  assets?: Record<string, { title?: string }>;
  outputRoots?: readonly OutputRootInfo[];
}

export interface ApprovalPresentation {
  requesterLabel: string;
  actionLabel: string;
  title: string;
  summary: string;
  facts: string[];
  executeMode: "admin" | "requester";
  danger: boolean;
  approveLabel: string;
}

function translated(map: Record<string, string>, value: string | undefined, fallback: string): string {
  if (!value) return fallback;
  const text = label(map, value);
  return text && text !== value ? text : fallback;
}

function paramString(params: JsonObject, key: string): string {
  const value = params[key];
  return typeof value === "string" ? value.trim() : "";
}

function paramItems(params: JsonObject): JsonObject[] {
  const value = params.items;
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is JsonObject => typeof item === "object" && item !== null && !Array.isArray(item));
}

function findSession(context: ApprovalPresentationContext | undefined, sessionId: string): SessionInfo | undefined {
  if (!sessionId || !context?.sessions) return undefined;
  return context.sessions.find((session) => session.session_id === sessionId);
}

function sessionLabel(context: ApprovalPresentationContext | undefined, sessionId: string): string {
  if (!sessionId) return "未知智能体";
  const session = findSession(context, sessionId);
  if (!session) return `会话 ${shortId(sessionId)}`;
  const name = session.principal.display_name?.trim() || session.principal.id?.trim();
  return name || `会话 ${shortId(sessionId)}`;
}

function requesterLabel(approval: ApprovalView, context: ApprovalPresentationContext | undefined): string {
  const requester = approval.requester;
  const session = requester.session_id ? findSession(context, requester.session_id) : undefined;
  const display = session?.principal.display_name?.trim() || requester.principal_id?.trim() || "";
  const kind =
    requester.kind === "admin"
      ? "管理员"
      : requester.kind === "human"
        ? "人类用户"
        : requester.kind === "ai"
          ? "AI 智能体"
          : "请求者";
  if (requester.kind === "admin") return display && display !== requester.principal_id ? `管理员「${display}」` : "管理员";
  return display ? `${kind}「${display}」` : kind;
}

function outputRootLabel(context: ApprovalPresentationContext | undefined, rootId: string): string {
  if (!rootId) return "未知输出目录";
  const root = context?.outputRoots?.find((item) => item.root_id === rootId);
  if (!root) return `输出目录 ${shortId(rootId)}`;
  const name = root.label?.trim();
  if (name && root.path) return `${name}（${root.path}）`;
  return name || root.path || `输出目录 ${shortId(rootId)}`;
}

function assetLabel(context: ApprovalPresentationContext | undefined, assetId: string): string {
  if (!assetId) return "未知素材";
  const title = context?.assets?.[assetId]?.title?.trim();
  return title || `素材 ${shortId(assetId)}`;
}

function sampleList(labels: readonly string[], limit = 3): string {
  if (labels.length === 0) return "";
  const shown = labels.slice(0, limit).join("、");
  return labels.length > limit ? `${shown} 等 ${labels.length} 个` : shown;
}

function itemAssetNames(params: JsonObject, context: ApprovalPresentationContext | undefined): string[] {
  const names: string[] = [];
  for (const item of paramItems(params)) {
    const assetId = typeof item.asset_id === "string" ? item.asset_id.trim() : "";
    names.push(assetLabel(context, assetId));
  }
  return names;
}

function patchFields(patch: JsonObject): string[] {
  const fields: string[] = [];
  for (const key of Object.keys(patch)) {
    let field = key;
    if (key === "tags_add" || key === "tags_remove") field = "tags";
    else if (key === "relations_add" || key === "relations_remove") field = "relations";
    if (!fields.includes(field)) fields.push(field);
  }
  return fields;
}

function fieldLabels(fields: readonly string[]): string[] {
  return fields.map((field) => translated(FIELD_LABELS, field, "未知字段"));
}

export function presentApproval(
  approval: ApprovalView,
  context?: ApprovalPresentationContext,
): ApprovalPresentation {
  const params: JsonObject = approval.params ?? {};
  const actionLabel = translated(APPROVAL_ACTION_LABELS, approval.action, "未知操作");
  const executable = isExecutableApprovalAction(approval.action);
  const executeMode: ApprovalPresentation["executeMode"] = executable ? "admin" : "requester";
  const approveLabel = executable ? "批准并执行" : "批准，等待 AI 重试";
  const requester = requesterLabel(approval, context);

  let title = "审批请求";
  let summary = "请确认请求内容后决定批准或拒绝。";
  let facts: string[] = [];
  let danger = false;

  switch (approval.action) {
    case "session.set_tier": {
      const sessionId = paramString(params, "session_id");
      const tier = paramString(params, "tier");
      const target = sessionLabel(context, sessionId);
      const targetTier = translated(TIER_LABELS, tier, "未知权限");
      const session = findSession(context, sessionId);
      title = `将「${target}」的权限改为「${targetTier}」`;
      summary = `批准并执行后，该智能体立即获得「${targetTier}」权限。`;
      facts = [`目标智能体：${target}`];
      if (session) facts.push(`当前权限：${translated(TIER_LABELS, session.tier, "未知权限")}`);
      facts.push(`目标权限：${targetTier}`);
      if (session?.client_name) facts.push(`客户端：${session.client_name}`);
      break;
    }
    case "session.grant_output_root":
    case "session.revoke_output_root": {
      const grant = approval.action === "session.grant_output_root";
      const sessionId = paramString(params, "session_id");
      const rootId = paramString(params, "root_id");
      const target = sessionLabel(context, sessionId);
      const root = outputRootLabel(context, rootId);
      if (grant) {
        title = `允许「${target}」导出到「${root}」`;
        summary = "批准并执行后，该智能体的连接可以导出文件到该目录。";
      } else {
        title = `取消「${target}」对「${root}」的导出授权`;
        summary = "批准并执行后，该智能体将不能再导出到该目录。";
      }
      facts = [`目标智能体：${target}`, `输出目录：${root}`];
      break;
    }
    case "output_root.add": {
      const path = paramString(params, "path");
      const name = paramString(params, "label");
      const root = name && path ? `${name}（${path}）` : name || path || "未知目录";
      title = `登记导出目录「${root}」`;
      summary = "批准并执行后，该目录可用于受控导出，并可授权给智能体。";
      facts = [`目录：${path || "未提供"}`];
      if (name) facts.push(`名称：${name}`);
      break;
    }
    case "output_root.remove": {
      const rootId = paramString(params, "root_id");
      const root = outputRootLabel(context, rootId);
      title = `移除导出目录「${root}」`;
      summary = "批准并执行后，已授权该目录的智能体将失去导出权限。";
      facts = [`输出目录：${root}`];
      danger = true;
      break;
    }
    case "admin.retention.purge": {
      const names = itemAssetNames(params, context);
      const count = names.length;
      const sample = sampleList(names);
      title =
        count === 1
          ? `提前永久清除素材「${names[0]}」`
          : count > 1
            ? `提前永久清除 ${count} 个回收站素材`
            : "提前永久清除回收站素材";
      summary =
        count > 0
          ? `批准并执行后，这些素材会被立即物理清除且无法恢复。包括：${sample}。`
          : "批准并执行后，将立即清除列表中的回收站素材且无法恢复。";
      facts = [`涉及素材：${count} 个`];
      if (sample) facts.push(`示例素材：${sample}`);
      facts.push("清除后无法恢复");
      danger = true;
      break;
    }
    case "assets.trash": {
      const names = itemAssetNames(params, context);
      const count = names.length;
      const sample = sampleList(names);
      title =
        count === 1
          ? `将素材「${names[0]}」移入回收站`
          : count > 1
            ? `将 ${count} 个素材移入回收站`
            : "将素材移入回收站";
      summary =
        `批准后需要 AI 重新发起同一请求，素材才会移入回收站；在保留期内可以恢复。` +
        (sample ? `包括：${sample}。` : "");
      facts = [`涉及素材：${count} 个`];
      if (sample) facts.push(`示例素材：${sample}`);
      danger = true;
      break;
    }
    case "assets.update_metadata": {
      const item = paramItems(params)[0];
      const assetId = typeof item?.asset_id === "string" ? item.asset_id.trim() : "";
      const asset = assetLabel(context, assetId);
      const patch =
        item && typeof item.patch === "object" && item.patch !== null && !Array.isArray(item.patch)
          ? (item.patch as JsonObject)
          : {};
      const labels = fieldLabels(patchFields(patch));
      const fieldsText = labels.length > 0 ? labels.join("、") : "元数据";
      title = labels.length > 0 ? `修改素材「${asset}」的${fieldsText}` : `修改素材「${asset}」的元数据`;
      summary = "批准后需要 AI 重新发起同一请求，受限字段的修改才会写入。";
      facts = [`目标素材：${asset}`, `涉及字段：${fieldsText}`];
      break;
    }
    case "assets.revert_metadata": {
      const item = paramItems(params)[0];
      const assetId = typeof item?.asset_id === "string" ? item.asset_id.trim() : "";
      const asset = assetLabel(context, assetId);
      const toRevision = typeof item?.to_revision === "number" ? item.to_revision : null;
      const fields =
        item && Array.isArray(item.fields)
          ? item.fields.filter((value): value is string => typeof value === "string")
          : [];
      const labels = fieldLabels(fields);
      const fieldsText = labels.length > 0 ? labels.join("、") : "全部字段";
      const revisionText = toRevision === null ? "历史修订" : `修订 ${toRevision}`;
      title = labels.length > 0
        ? `将素材「${asset}」的${fieldsText}回退到${revisionText}`
        : `将素材「${asset}」回退到${revisionText}`;
      summary = "批准后需要 AI 重新发起同一请求，元数据才会回退到历史修订。";
      facts = [`目标素材：${asset}`, `涉及字段：${fieldsText}`];
      if (toRevision !== null) facts.push(`目标修订：${toRevision}`);
      break;
    }
    default: {
      title = "未知审批请求";
      summary = "该审批动作不在当前界面的展示范围内，请展开技术详情确认后再决定。";
      break;
    }
  }

  return {
    requesterLabel: requester,
    actionLabel,
    title,
    summary,
    facts,
    executeMode,
    danger,
    approveLabel,
  };
}
