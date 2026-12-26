/**
 * Pure helpers for the analysis supervision view. Core owns coverage
 * accounting; these helpers only derive UI affordances from reported counts.
 */

import type { AnalysisTaskCoverage } from "./types/index.ts";

type RetryableCoverage = Pick<
  AnalysisTaskCoverage,
  "failed_assets" | "partial_assets" | "units_failed" | "units_unknown"
>;

/**
 * The coverage card offers the quick "retry failed" action when any unit
 * failed or is unknown. A partially covered asset can contain failed units
 * while `failed_assets` stays 0, so unit counts must be checked too.
 * `partial_assets` alone is not sufficient: waiting or pending units make an
 * asset partial without creating anything to retry.
 */
export function hasRetryableFailures(task: RetryableCoverage): boolean {
  return task.failed_assets > 0 || task.units_failed > 0 || task.units_unknown > 0;
}

/** Tooltip for the quick retry action, naming what Core will requeue. */
export function retryFailedHint(task: RetryableCoverage): string {
  if (!hasRetryableFailures(task)) return "当前范围没有失败的单元";
  const details: string[] = [];
  if (task.failed_assets > 0) details.push(`失败资产 ${task.failed_assets}`);
  if (task.units_failed > 0) details.push(`失败单元 ${task.units_failed}`);
  if (task.units_unknown > 0) details.push(`未知单元 ${task.units_unknown}`);
  const partialOnly = task.failed_assets === 0 && task.partial_assets > 0;
  return partialOnly
    ? `仅重试部分完成资产中的失败项（${details.join("，")}）`
    : `仅重试失败项（${details.join("，")}）`;
}
