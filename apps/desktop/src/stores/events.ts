/**
 * Event stream watcher: the single place that calls `events.watch`. It runs a
 * long-poll loop, advances the cursor, detects gaps and epoch resets, and
 * turns delivered events into per-domain "invalidation generations" that views
 * watch to re-read their own read models. Reconnection retries from the same
 * cursor; duplicate sequence numbers are dropped by `applyEventPage`.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import {
  addImpact,
  addSupplementalImpact,
  applyEventPage,
  emptyImpact,
  emptySupplementalImpact,
  supplementalEventImpact,
  type EventImpact,
  type SupplementalImpact,
} from "../core/eventCursor.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError, Event } from "../core/types/index.ts";

export const POLL_INTERVAL_MS = 2000;
export const WATCH_TIMEOUT_MS = 5000;
export const PAGE_LIMIT = 200;
const RING_SIZE = 300;
const MAX_PAGES_PER_CYCLE = 50;

export interface EventsState {
  running: boolean;
  inFlight: boolean;
  afterSeq: number;
  latestSeq: number;
  oldestAvailableSeq: number;
  streamEpoch: number;
  hasMore: boolean;
  /** Total invalidation generation (every gap bumps it). */
  generation: number;
  gapCount: number;
  /** Per-domain invalidation generations; views re-read when theirs changes. */
  assets: number;
  collections: number;
  sessions: number;
  jobs: number;
  approvals: number;
  deliveries: number;
  polls: number;
  lastPollAt: string | null;
  error: ApiError | null;
  /** Newest events for the live stream, ascending `seq`. */
  recent: Event[];
}

function initialState(): EventsState {
  return {
    running: false,
    inFlight: false,
    afterSeq: 0,
    latestSeq: 0,
    oldestAvailableSeq: 0,
    streamEpoch: 0,
    hasMore: false,
    generation: 0,
    gapCount: 0,
    assets: 0,
    collections: 0,
    sessions: 0,
    jobs: 0,
    approvals: 0,
    deliveries: 0,
    polls: 0,
    lastPollAt: null,
    error: null,
    recent: [],
  };
}

export const events = reactive<EventsState>(initialState());

let retryTimer: ReturnType<typeof setTimeout> | null = null;
let retryResolve: (() => void) | null = null;
let activeLoop = 0;

/** Make every read model stale; used after (re)connecting. */
export function invalidateAll(): void {
  events.generation += 1;
  events.assets += 1;
  events.collections += 1;
  events.sessions += 1;
  events.jobs += 1;
  events.approvals += 1;
  events.deliveries += 1;
}

function pushRecent(delivered: Event[]): void {
  if (delivered.length === 0) return;
  events.recent.push(...delivered);
  if (events.recent.length > RING_SIZE) events.recent.splice(0, events.recent.length - RING_SIZE);
}

function applyImpact(impact: EventImpact): void {
  if (impact.assets) events.assets += 1;
  if (impact.collections) events.collections += 1;
  if (impact.sessions) events.sessions += 1;
  if (impact.jobs) events.jobs += 1;
}

function applySupplementalImpact(impact: SupplementalImpact): void {
  if (impact.sessions) events.sessions += 1;
  if (impact.jobs) events.jobs += 1;
  if (impact.approvals) events.approvals += 1;
  if (impact.deliveries) events.deliveries += 1;
}

async function pollCycle(): Promise<void> {
  events.inFlight = true;
  // Impacts are coalesced per cycle so a burst of events re-reads each view once.
  const impact = emptyImpact();
  const supplemental = emptySupplementalImpact();
  try {
    for (let page = 0; page < MAX_PAGES_PER_CYCLE; page += 1) {
      const result = await api.eventsWatch({
        after_seq: events.afterSeq,
        limit: PAGE_LIMIT,
        timeout_ms: page === 0 ? WATCH_TIMEOUT_MS : 0,
      });
      const step = applyEventPage(
        {
          afterSeq: events.afterSeq,
          generation: events.generation,
          gapCount: events.gapCount,
          pages: 1,
          streamEpoch: events.streamEpoch,
        },
        result,
      );
      events.afterSeq = step.state.afterSeq;
      events.generation = step.state.generation;
      events.gapCount = step.state.gapCount;
      events.streamEpoch = result.stream_epoch;
      events.latestSeq = result.latest_seq;
      events.oldestAvailableSeq = result.oldest_available_seq;
      events.hasMore = result.has_more;
      addImpact(impact, step.impact);
      for (const event of step.events) addSupplementalImpact(supplemental, supplementalEventImpact(event.event_type));
      pushRecent(step.events);
      if (step.gap) {
        impact.assets = impact.collections = impact.sessions = impact.jobs = true;
        supplemental.sessions = supplemental.jobs = supplemental.approvals = true;
        supplemental.deliveries = true;
      }
      if (result.timed_out || !result.has_more || step.stalled) break;
    }
    events.error = null;
  } catch (error) {
    events.error = normalizeError(error);
  } finally {
    events.inFlight = false;
    events.polls += 1;
    events.lastPollAt = new Date().toISOString();
    applyImpact(impact);
    applySupplementalImpact(supplemental);
  }
}

function waitBeforeRetry(ms: number): Promise<void> {
  return new Promise((resolve) => {
    retryResolve = resolve;
    retryTimer = setTimeout(() => {
      retryTimer = null;
      retryResolve = null;
      resolve();
    }, ms);
  });
}

async function watchLoop(token: number): Promise<void> {
  while (events.running && token === activeLoop) {
    await pollCycle();
    if (!events.running || token !== activeLoop) return;
    // On transport errors retry from the same cursor after a short backoff.
    if (events.error) await waitBeforeRetry(POLL_INTERVAL_MS);
  }
}

/**
 * Start following the stream from `fromSeq` (Core's current `event_seq`).
 * Everything read before this point is considered stale, so views reload once.
 */
export function startEvents(fromSeq: number): void {
  stopEvents();
  const fresh = initialState();
  fresh.afterSeq = Math.max(0, fromSeq);
  fresh.latestSeq = Math.max(0, fromSeq);
  fresh.running = true;
  Object.assign(events, fresh);
  invalidateAll();
  activeLoop += 1;
  const token = activeLoop;
  void watchLoop(token);
}

export function stopEvents(): void {
  events.running = false;
  activeLoop += 1;
  if (retryTimer !== null) {
    clearTimeout(retryTimer);
    retryTimer = null;
  }
  if (retryResolve) {
    const resolve = retryResolve;
    retryResolve = null;
    resolve();
  }
}

/** Fetch the current tail position when `server.info` does not carry it. */
export async function latestEventSeq(): Promise<number> {
  const result = await api.eventsRead({ after_seq: 0, limit: 1 });
  return result.latest_seq;
}
