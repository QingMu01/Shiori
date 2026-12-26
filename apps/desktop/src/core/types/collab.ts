import type { JsonObject } from "./common.ts";

// ---------------------------------------------------------------------------
// Conflict decisions (contract §8.70)
// ---------------------------------------------------------------------------

export type ConflictDecisionKind = "metadata" | "frame_structure";

export interface ConflictDecisionView {
  decision_id: string;
  asset_id: string;
  kind: ConflictDecisionKind;
  base_ref: string;
  expected_ref: string;
  result_ref?: string;
  choices: JsonObject[];
  actor: JsonObject;
  created_at: string;
  detail: JsonObject;
}

export interface ConflictDecisionListParams {
  asset_id?: string;
  kind?: ConflictDecisionKind;
  limit?: number;
  cursor?: string;
}

export interface ConflictDecisionListResult {
  decisions: ConflictDecisionView[];
  has_more: boolean;
  next_cursor?: string;
}
