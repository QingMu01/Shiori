/** Pure formatting helpers for the asset detail data panel and frame table. */

import { formatBytes, formatDuration, formatNumber, formatPercent, formatTime, shortId } from "../format.ts";
import { FRAME_MODE_LABELS, GRID_ORDER_LABELS, label } from "../labels.ts";
import type { AssetView, FrameView, SequenceView, VersionView } from "../types/index.ts";

export interface AssetFactRow {
  label: string;
  value: string;
  mono?: boolean;
}

/** Timing and loop summary for one playback sequence. */
export function sequenceTimingText(sequence: SequenceView): string {
  let timing = "无计时";
  if (Array.isArray(sequence.frame_durations_ms) && sequence.frame_durations_ms.length > 0) {
    const total = sequence.frame_durations_ms.reduce((sum, value) => sum + value, 0);
    timing = `逐帧时长 ${formatDuration(total)}`;
  } else if (typeof sequence.fps === "number" && Number.isFinite(sequence.fps)) {
    timing = `${sequence.fps} fps`;
  }
  const frames = `${sequence.frames.length} 帧`;
  return `${frames} · ${timing} · ${sequence.loop ? "循环" : "单次"}`;
}

/** Grid geometry summary; null for non-grid frame maps. */
export function gridSummaryText(version: VersionView): string | null {
  const grid = version.frame_map.grid;
  if (!grid) return null;
  return [
    `${grid.columns} 列 × ${grid.rows} 行`,
    label(GRID_ORDER_LABELS, grid.order) || grid.order,
    `原点 (${grid.origin[0]}, ${grid.origin[1]})`,
    `单元格 (${grid.cell[0]}, ${grid.cell[1]})`,
    `间隙 (${grid.gap[0]}, ${grid.gap[1]})`,
  ].join(" · ");
}

/** One frame's geometry for the compact frame table. */
export function frameGeometryText(frame: FrameView): string {
  const parts = [`(${frame.rect.x}, ${frame.rect.y}) ${frame.rect.width}×${frame.rect.height}`];
  if (frame.source_file !== "primary" || (frame.source_file_ordinal ?? 0) !== 0) {
    parts.push(`${frame.source_file}#${frame.source_file_ordinal ?? 0}`);
  }
  if (frame.rotated) parts.push("旋转 90°");
  if (frame.trim) {
    parts.push(`裁边 (${frame.trim.x}, ${frame.trim.y} ${frame.trim.width}×${frame.trim.height})`);
  }
  if (frame.source_size) {
    parts.push(`源尺寸 ${frame.source_size.width}×${frame.source_size.height}`);
  }
  if (frame.pivot) parts.push(`pivot (${frame.pivot.x}, ${frame.pivot.y})`);
  if (frame.empty) parts.push("空帧");
  return parts.join(" · ");
}

/** At-a-glance technical facts shown beside the asset preview. */
export function assetFactRows(asset: AssetView): AssetFactRow[] {
  const version = asset.version;
  const facts = version.technical_facts;
  const summary = version.frame_structure_summary;
  const rows: AssetFactRow[] = [];

  rows.push({ label: "尺寸", value: `${facts.source_width} × ${facts.source_height} px` });

  const rawMode = version.frame_map.mode as string;
  const mode =
    rawMode === "none" || rawMode === ""
      ? "无帧结构"
      : label(FRAME_MODE_LABELS, rawMode) || rawMode;
  const empty = summary.empty_slot_count > 0 ? `（含 ${summary.empty_slot_count} 空槽）` : "";
  const cell =
    summary.cell_width !== undefined && summary.cell_height !== undefined
      ? ` · 单元格 ${summary.cell_width}×${summary.cell_height}`
      : "";
  rows.push({ label: "帧结构", value: `${mode} · ${summary.slot_count} 槽${empty}${cell}` });

  const grid = gridSummaryText(version);
  if (grid) rows.push({ label: "网格", value: grid });

  if (version.sequences.length > 0 && summary.playback_frame_count !== undefined) {
    const timing =
      summary.fps !== undefined
        ? `${summary.fps} fps`
        : summary.frame_durations_ms && summary.frame_durations_ms.length > 0
          ? "逐帧时长"
          : "无计时";
    const total =
      summary.total_duration_ms !== undefined ? ` · 共 ${formatDuration(summary.total_duration_ms)}` : "";
    const loop = summary.loop === undefined ? "" : ` · ${summary.loop ? "循环" : "单次"}`;
    const sequence = summary.default_sequence ?? version.default_sequence ?? version.sequences[0]?.name;
    rows.push({
      label: "播放",
      value: `${summary.playback_frame_count} 帧 · ${timing}${loop}${total}${sequence ? ` · 序列 ${sequence}` : ""}`,
    });
  } else {
    rows.push({ label: "播放", value: "无播放序列（静态图）" });
  }

  rows.push({
    label: "透明",
    value: [
      facts.has_alpha_channel ? "含 Alpha" : "无 Alpha",
      `透明像素 ${formatPercent(facts.transparent_pixel_count, facts.total_pixel_count)}（${formatNumber(facts.transparent_pixel_count)} / ${formatNumber(facts.total_pixel_count)}）`,
      ...(facts.is_fully_opaque ? ["完全不透明"] : []),
    ].join(" · "),
  });

  const primary = version.file_refs.find((ref) => ref.role === "primary") ?? version.file_refs[0];
  rows.push({
    label: "源文件",
    value: `${primary?.name ?? "—"} · ${facts.mime} · ${formatBytes(facts.size_bytes)}${
      version.file_refs.length > 1 ? ` · 共 ${version.file_refs.length} 个文件` : ""
    }`,
  });
  rows.push({ label: "位置", value: asset.placement.path, mono: true });
  rows.push({
    label: "版本",
    value: `v${version.version_number} · ${version.origin} · ${shortId(version.version_id)}`,
  });
  rows.push({
    label: "修订",
    value: `元数据修订 ${asset.metadata_revision} · 当前版本 ${shortId(asset.current_version_id)}`,
  });
  rows.push({
    label: "时间",
    value: `创建 ${formatTime(asset.created_at)} · 更新 ${formatTime(asset.updated_at)}`,
  });
  return rows;
}
