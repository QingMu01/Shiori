import type { JsonObject } from "./common.ts";

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

export interface Event {
  seq: number;
  event_type: string;
  at: string;
  data: JsonObject;
}

export interface EventsReadResult {
  events: Event[];
  next_seq: number;
  latest_seq: number;
  oldest_available_seq: number;
  has_more: boolean;
  gap: boolean;
  /** Stream epoch; Core bumps it on restore so clients re-read their views. */
  stream_epoch?: number;
}

export interface EventsWatchResult extends EventsReadResult {
  stream_epoch: number;
  timed_out: boolean;
}
