/** View selection and cross-view hand-offs; pure view state, never persisted. */

import { reactive } from "vue";

import type { AnalysisBatchParams } from "../core/types/index.ts";

export type ViewId = "library" | "import" | "agents" | "inbox" | "settings";
export type LibraryTab = "assets" | "trash" | "collections";
export type AgentsTab = "agents" | "activity";
export type InboxTab = "approvals" | "jobs";
export type SettingsSection = "workspace" | "ai" | "delivery" | "backup" | "rules" | "diagnostics";

export interface ViewDefinition {
  id: ViewId;
  label: string;
  hint: string;
}

export const VIEWS: readonly ViewDefinition[] = [
  { id: "library", label: "素材库", hint: "浏览、搜索与整理当前素材库，管理回收站与集合" },
  { id: "import", label: "导入", hint: "选择文件、识别帧结构、预览并提交导入" },
  { id: "agents", label: "智能体", hint: "连接 AI、管理权限、查看活动与审计" },
  { id: "inbox", label: "待处理", hint: "当前素材库的审批请求与失败任务" },
  { id: "settings", label: "设置", hint: "工作区与库、AI 与分析、导出与交付、数据备份、规则与系统诊断" },
];

export const LIBRARY_TABS: readonly { id: LibraryTab; label: string }[] = [
  { id: "assets", label: "素材" },
  { id: "trash", label: "回收站" },
  { id: "collections", label: "集合" },
];

export const AGENTS_TABS: readonly { id: AgentsTab; label: string }[] = [
  { id: "agents", label: "智能体" },
  { id: "activity", label: "活动与审计" },
];

export const INBOX_TABS: readonly { id: InboxTab; label: string }[] = [
  { id: "approvals", label: "审批" },
  { id: "jobs", label: "任务" },
];

export interface NavigationState {
  active: ViewId;
  libraryTab: LibraryTab;
  agentsTab: AgentsTab;
  inboxTab: InboxTab;
  settingsSection: SettingsSection;
  /** Job to open in the inbox task tab; consumed by JobsView. */
  openJobId: string | null;
  /** Library the job hand-off belongs to, so another library never consumes it. */
  openJobLibraryId: string | null;
  /** Asset to select in the library view; consumed by LibraryView. */
  openAssetId: string | null;
  /** Library the asset hand-off belongs to (cross-library search routing). */
  openAssetLibraryId: string | null;
  /** Prefilled batch form for the AI analysis settings (e.g. retry failed units). */
  batchPreset: AnalysisBatchParams | null;
}

export const navigation = reactive<NavigationState>({
  active: "library",
  libraryTab: "assets",
  agentsTab: "agents",
  inboxTab: "approvals",
  settingsSection: "ai",
  openJobId: null,
  openJobLibraryId: null,
  openAssetId: null,
  openAssetLibraryId: null,
  batchPreset: null,
});

export function goTo(view: ViewId): void {
  navigation.active = view;
}

export function openJob(jobId: string, libraryId?: string | null): void {
  navigation.openJobId = jobId;
  navigation.openJobLibraryId = libraryId?.trim() || null;
  navigation.inboxTab = "jobs";
  navigation.active = "inbox";
}

export function openAsset(assetId: string, libraryId?: string | null): void {
  navigation.openAssetId = assetId;
  navigation.openAssetLibraryId = libraryId?.trim() || null;
  navigation.libraryTab = "assets";
  navigation.active = "library";
}

export function clearAssetHandoff(): void {
  navigation.openAssetId = null;
  navigation.openAssetLibraryId = null;
}

export function clearJobHandoff(): void {
  navigation.openJobId = null;
  navigation.openJobLibraryId = null;
}

export function presetBatch(params: AnalysisBatchParams): void {
  navigation.batchPreset = params;
  navigation.settingsSection = "ai";
  navigation.active = "settings";
}

export function openSettings(section?: SettingsSection): void {
  if (section) navigation.settingsSection = section;
  navigation.active = "settings";
}

export function openImport(): void {
  navigation.active = "import";
}

export function openLibrary(tab?: LibraryTab): void {
  if (tab) navigation.libraryTab = tab;
  navigation.active = "library";
}

export function openInbox(tab?: InboxTab): void {
  if (tab) navigation.inboxTab = tab;
  navigation.active = "inbox";
}

export function openAgents(tab?: AgentsTab): void {
  if (tab) navigation.agentsTab = tab;
  navigation.active = "agents";
}
