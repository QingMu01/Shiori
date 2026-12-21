/** View selection and cross-view hand-offs; pure view state, never persisted. */

import { reactive } from "vue";

import type { AnalysisBatchParams } from "../core/types.ts";

export type ViewId =
  | "status"
  | "sessions"
  | "approvals"
  | "activity"
  | "jobs"
  | "import"
  | "organize"
  | "collections"
  | "analysis"
  | "settings";

export interface ViewDefinition {
  id: ViewId;
  label: string;
  hint: string;
}

export const VIEWS: readonly ViewDefinition[] = [
  { id: "status", label: "状态", hint: "运行时目录、服务器信息、维护开关与事件游标" },
  { id: "sessions", label: "会话与授权", hint: "自动只读会话、提权、有效期、撤销与输出根授权" },
  { id: "approvals", label: "审批", hint: "待审批请求、决定、执行、撤销与过期状态" },
  { id: "activity", label: "活动与审计", hint: "实时事件流与完整审计" },
  { id: "jobs", label: "任务", hint: "导入、分析、导出与另存任务的进度及逐项结果" },
  { id: "import", label: "导入与切分", hint: "选择导入根、自动检测帧结构、预演确认与提交导入" },
  { id: "organize", label: "整理", hint: "搜索、预览、编辑元数据、复核与回退" },
  { id: "collections", label: "集合", hint: "虚拟集合与成员管理" },
  { id: "analysis", label: "分析进度", hint: "覆盖率、批次预演与用量" },
  { id: "settings", label: "管理设置", hint: "分析策略、提供方、字段策略、词表、输入/输出根、审批策略与备份恢复" },
];

interface NavigationState {
  active: ViewId;
  /** Job to open in the task drawer; consumed by the Jobs view. */
  openJobId: string | null;
  /** Asset to select in the organize view; consumed by the Organize view. */
  openAssetId: string | null;
  /** Prefilled batch form for the analysis view (e.g. retry failed units). */
  batchPreset: AnalysisBatchParams | null;
}

export const navigation = reactive<NavigationState>({
  active: "status",
  openJobId: null,
  openAssetId: null,
  batchPreset: null,
});

export function goTo(view: ViewId): void {
  navigation.active = view;
}

export function openJob(jobId: string): void {
  navigation.openJobId = jobId;
  navigation.active = "jobs";
}

export function openAsset(assetId: string): void {
  navigation.openAssetId = assetId;
  navigation.active = "organize";
}

export function presetBatch(params: AnalysisBatchParams): void {
  navigation.batchPreset = params;
  navigation.active = "analysis";
}
