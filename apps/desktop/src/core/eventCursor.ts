/**
 * Pure event-cursor logic for `events.read` (contract §8.7). It only works on
 * values, so the store around it stays thin and this file is unit-tested
 * without a Core.
 */

import type { Event, EventsReadResult } from "./types/index.ts";

export interface CursorState {
  /** Every event with `seq <= afterSeq` has already been handed to the views. */
  afterSeq: number;
  /** Bumped on every gap: read models built before this generation are stale. */
  generation: number;
  gapCount: number;
  pages: number;
  /** Last observed stream epoch; a change means the event stream was reset. */
  streamEpoch?: number;
}

/** Which read models the delivered events may have changed. */
export interface EventImpact {
  assets: boolean;
  collections: boolean;
  sessions: boolean;
  jobs: boolean;
}

export interface CursorStep {
  state: CursorState;
  /** Delivered events, ascending `seq`. */
  events: Event[];
  gap: boolean;
  /** `has_more` is set but the cursor cannot advance; polling again cannot help. */
  stalled: boolean;
  impact: EventImpact;
}

export function initialCursor(afterSeq = 0): CursorState {
  return { afterSeq: Math.max(0, Math.trunc(afterSeq)), generation: 0, gapCount: 0, pages: 1 };
}

export function emptyImpact(): EventImpact {
  return { assets: false, collections: false, sessions: false, jobs: false };
}

/** Membership counts change with asset lifecycle too, so both are refreshed. */
export function eventImpact(eventType: string): EventImpact {
  const impact = emptyImpact();
  if (eventType.startsWith("asset.") || eventType.startsWith("collection.")) {
    impact.assets = true;
    impact.collections = true;
  } else if (eventType === "job.updated") {
    impact.jobs = true;
  } else if (eventType === "session.changed") {
    impact.sessions = true;
  }
  return impact;
}

/** Merge `addition` into `target` in place; used to coalesce one poll cycle. */
export function addImpact(target: EventImpact, addition: EventImpact): void {
  target.assets = target.assets || addition.assets;
  target.collections = target.collections || addition.collections;
  target.sessions = target.sessions || addition.sessions;
  target.jobs = target.jobs || addition.jobs;
}

export function mergeImpact(a: EventImpact, b: EventImpact): EventImpact {
  const merged = { ...a };
  addImpact(merged, b);
  return merged;
}

export function impactOf(events: readonly Event[]): EventImpact {
  const impact = emptyImpact();
  for (const event of events) addImpact(impact, eventImpact(event.event_type));
  return impact;
}


/** Domains added after stage 3.1 that share the same polling loop. */
export interface SupplementalImpact {
  sessions: boolean;
  jobs: boolean;
  approvals: boolean;
  deliveries: boolean;
}

export function emptySupplementalImpact(): SupplementalImpact {
  return { sessions: false, jobs: false, approvals: false, deliveries: false };
}

/**
 * Extra read-model invalidations for events outside the original four
 * domains. Kept separate from `EventImpact` so existing cursor tests remain
 * stable while the poller still wakes up new views.
 */
export function supplementalEventImpact(eventType: string): SupplementalImpact {
  const impact = emptySupplementalImpact();
  if (eventType.startsWith("approval.")) {
    impact.approvals = true;
  }
  if (eventType === "export.delivered" || eventType === "export.failed") {
    impact.deliveries = true;
    impact.jobs = true;
  }
  if (eventType === "library.restored") {
    impact.sessions = true;
    impact.jobs = true;
    impact.approvals = true;
    impact.deliveries = true;
  }
  return impact;
}

export function addSupplementalImpact(target: SupplementalImpact, addition: SupplementalImpact): void {
  target.sessions = target.sessions || addition.sessions;
  target.jobs = target.jobs || addition.jobs;
  target.approvals = target.approvals || addition.approvals;
  target.deliveries = target.deliveries || addition.deliveries;
}

/**
 * Advance the cursor by one `events.read` page.
 *
 * Core reports `gap = true` when events between the old cursor and the oldest
 * retained one were lost; the contract says to continue from the returned
 * `next_seq`, and the caller must re-read its read models. A stream whose
 * `latest_seq` moved backwards means the runtime now serves another library,
 * which is the same situation for every cached read model.
 */
export function applyEventPage(state: CursorState, page: EventsReadResult): CursorStep {
  const reset = page.latest_seq < state.afterSeq;
  // A changed epoch (e.g. after restore) resets the stream even when sequence
  // numbers continue, so cached read models must reload.
  const epochChanged =
    page.stream_epoch !== undefined &&
    state.streamEpoch !== undefined &&
    page.stream_epoch !== state.streamEpoch;
  const seen = new Set<number>();
  const events = [...page.events]
    .sort((a, b) => a.seq - b.seq)
    .filter((event) => {
      // Reconnected clients may see rows at or before their cursor again.
      if (!reset && event.seq <= state.afterSeq) return false;
      if (seen.has(event.seq)) return false;
      seen.add(event.seq);
      return true;
    });
  const gap = page.gap || reset || epochChanged;
  const lastSeq = events.length > 0 ? events[events.length - 1].seq : state.afterSeq;
  const afterSeq = reset ? Math.max(0, page.latest_seq) : Math.max(state.afterSeq, page.next_seq, lastSeq);
  const stalled = page.has_more && !gap && afterSeq <= state.afterSeq;
  const nextState: CursorState = {
    afterSeq,
    generation: state.generation + (gap ? 1 : 0),
    gapCount: state.gapCount + (gap ? 1 : 0),
    pages: state.pages + 1,
  };
  if (page.stream_epoch !== undefined) nextState.streamEpoch = page.stream_epoch;
  return {
    state: nextState,
    events,
    gap,
    stalled,
    impact: impactOf(events),
  };
}
