import type { SearchServiceStatus } from "./types/index.ts";

export function searchServiceStateLabel(status: SearchServiceStatus): string {
  return status.enabled ? "已启用" : "已关闭";
}

export function searchServiceEndpointLabel(status: SearchServiceStatus): string {
  return status.endpoint ?? "未配置";
}

export function searchServiceSnapshotSummary(status: SearchServiceStatus): string {
  if (!status.snapshot_exists) return "快照未生成";
  if (!status.snapshot_valid) return "快照无效";
  if (!status.snapshot_in_sync) {
    const snapshotGeneration =
      status.snapshot_index_generation === undefined
        ? "?"
        : String(status.snapshot_index_generation);
    return `快照不同步（快照代次 ${snapshotGeneration} / 当前 ${status.current_index_generation}）`;
  }
  return `快照同步（${status.snapshot_document_count} 条文档）`;
}
