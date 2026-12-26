/**
 * Pure helpers for the metadata conflict-merge dialog. Core still owns every
 * field rule, normalization and validation; these helpers only turn conflict
 * values into editable text and assemble the `choices` array.
 */

import type { JsonValue, MergeDecision, MetadataMergeChoice, MetadataMergeConflict } from "../types/index.ts";

export interface ConflictDecisionDraft {
  decision: MergeDecision;
  /** JSON text edited by the operator when `decision === "manual"`. */
  manual: string;
}

export function manualValueText(value: JsonValue | undefined): string {
  return value === undefined ? "null" : JSON.stringify(value);
}

export function parseManualValue(text: string): { ok: true; value: JsonValue } | { ok: false; error: string } {
  try {
    return { ok: true, value: JSON.parse(text) as JsonValue };
  } catch (error) {
    return { ok: false, error: `不是合法 JSON：${error instanceof Error ? error.message : String(error)}` };
  }
}

/** Every conflict starts on `current` (keep the authoritative value) until changed. */
export function initialConflictDecisions(
  conflicts: readonly MetadataMergeConflict[],
): Record<string, ConflictDecisionDraft> {
  const drafts: Record<string, ConflictDecisionDraft> = {};
  for (const conflict of conflicts) {
    drafts[conflict.field] = {
      decision: "current",
      manual: manualValueText(conflict.current),
    };
  }
  return drafts;
}

export function buildMergeChoices(
  conflicts: readonly MetadataMergeConflict[],
  drafts: Record<string, ConflictDecisionDraft>,
): { ok: true; choices: MetadataMergeChoice[] } | { ok: false; error: string } {
  const choices: MetadataMergeChoice[] = [];
  for (const conflict of conflicts) {
    const draft = drafts[conflict.field];
    if (!draft) {
      return { ok: false, error: `缺少字段 ${conflict.field} 的合并决定` };
    }
    if (draft.decision === "manual") {
      const parsed = parseManualValue(draft.manual);
      if (!parsed.ok) {
        return { ok: false, error: `${conflict.field}: ${parsed.error}` };
      }
      choices.push({ field: conflict.field, decision: "manual", value: parsed.value });
    } else {
      choices.push({ field: conflict.field, decision: draft.decision });
    }
  }
  return { ok: true, choices };
}

/** JSON text for display in a compact comparison table. */
export function conflictValueText(value: JsonValue | undefined): string {
  if (value === undefined) return "（缺失）";
  if (value === null) return "null";
  if (typeof value === "string") return value;
  return JSON.stringify(value);
}
