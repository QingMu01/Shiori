/**
 * Read-only multi-library coordinator access for the desktop shell.
 *
 * The Rust bridge resolves the hub state directory from the user environment
 * and talks to each registered Core through `shiori-api`; the window never
 * chooses a filesystem path and never sees a Core token. Cross-library ranking,
 * deduplication, permissions and offline coverage are decided by `shiori-hub`.
 */

import { isDesktopAvailable } from "./desktop.ts";
import { desktopInvoke, desktopUnavailableError } from "../transport.ts";
import type { SearchCard, SearchFacts } from "../types/index.ts";

export interface HubLibrary {
  alias: string;
  library_id: string;
  name?: string | null;
  weight: number;
  library_dir: string;
  runtime_dir: string;
  added_at: string;
  online: boolean;
  schema_version?: number | null;
  served_library_id?: string | null;
  matches_registration?: boolean | null;
  error_code?: string | null;
  error?: string | null;
}

export interface HubStatusResult {
  hub_dir: string;
  libraries: HubLibrary[];
}

export interface HubDuplicateSource {
  library_id: string;
  library_alias: string;
  library_name?: string | null;
  asset_id: string;
  version_id: string;
  title?: string | null;
  rank: number;
  score: number;
}

export interface HubSearchItem {
  asset_id: string;
  version_id: string;
  asset_class: SearchCard["asset_class"];
  title?: string | null;
  summary?: string | null;
  tags?: string[];
  facts?: Partial<SearchFacts>;
  library_id: string;
  library_alias: string;
  library_name?: string | null;
  duplicate_sources: HubDuplicateSource[];
  rank: number;
  score: number;
  shared_version_id: boolean;
}

export interface HubLibraryCoverage {
  library_id: string;
  library_alias: string;
  library_name?: string | null;
  online: boolean;
  index_generation?: number | null;
  error_code?: string | null;
  error?: string | null;
}

export interface HubCoverage {
  requested: number;
  online: number;
  offline: number;
  partial: boolean;
  libraries: HubLibraryCoverage[];
}

export interface HubSearchResult {
  query?: string | null;
  items: HubSearchItem[];
  coverage: HubCoverage;
  index_generations: Record<string, number>;
  has_more: boolean;
  next_cursor?: string | null;
  truncated: boolean;
  truncation_reasons: string[];
  notes: string[];
}

export interface HubSearchOptions {
  query: string;
  libraries?: string[];
  limit?: number;
}

export function hubLibraryTitle(library: Pick<HubLibrary, "alias" | "name">): string {
  const name = library.name?.trim();
  return name ? `${name}（${library.alias}）` : library.alias;
}

export function hubCoverageSummary(coverage: HubCoverage): string {
  if (coverage.requested === 0) return "未请求素材库";
  const base = `请求 ${coverage.requested} 个库：在线 ${coverage.online}，离线 ${coverage.offline}`;
  return coverage.partial ? `${base}（部分覆盖）` : base;
}

export function hubSearchNoteLabel(note: string): string {
  if (note === "hub_rrf_merge") return "按库排名 RRF 合并";
  if (note === "mixed_model_spaces") return "跨模型空间仅按排名合并，不比较原始分数";
  if (note === "all_libraries_offline") return "全部已注册库离线，未返回结果";
  if (note === "content_fingerprint_unavailable") return "部分结果内容指纹不可用，未参与跨库去重";
  if (note.startsWith("library_result_limit:")) {
    return `库 ${note.slice("library_result_limit:".length)} 的结果达到单库上限`;
  }
  return note;
}

export function hubSourceLabel(item: Pick<HubSearchItem, "library_alias" | "library_name">): string {
  const name = item.library_name?.trim();
  return name ? `${name}（${item.library_alias}）` : item.library_alias;
}

export async function listHubLibraries(): Promise<HubStatusResult> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("多库状态需要在桌面应用中使用；浏览器联调模式不能读取 Hub 状态。");
  }
  return desktopInvoke<HubStatusResult>("hub_libraries");
}

export async function searchHub(options: HubSearchOptions): Promise<HubSearchResult> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("跨库检索需要在桌面应用中使用；浏览器联调模式不能调用 Hub。");
  }
  const query = options.query.trim();
  const libraries = options.libraries?.map((item) => item.trim()).filter(Boolean) ?? [];
  return desktopInvoke<HubSearchResult>("hub_search", {
    query: query || null,
    libraries: libraries.length > 0 ? libraries : null,
    limit: options.limit ?? null,
  });
}
