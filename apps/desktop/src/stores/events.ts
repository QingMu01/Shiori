/**
 * Event stream watcher: the single place that calls `events.watch`.
 *
 * Each library keeps its own long-poll loop state (cursor, epoch, gaps and
 * per-domain invalidation generations). Switching the active library stops the
 * old loop and resumes the target library from its own cursor instead of
 * mixing sequence numbers across libraries. Reconnection retries from the same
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
import { getActiveLibraryId, normalizeError } from "../core/transport.ts";
import type { ApiError, Event } from "../core/types/index.ts";
import { libraryContextKey } from "../core/workspace.ts";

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
  /** Library this state belongs to (absent for legacy single-library streams). */
  libraryId?: string | null;
}

function normalizeLibraryId(value: string | null | undefined): string | null {
  const trimmed = (value ?? "").trim();
  return trimmed ? trimmed : null;
}

function initialState(libraryId: string | null): EventsState {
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
    ...(libraryId ? { libraryId } : {}),
  };
}

function cloneState(state: EventsState): EventsState {
  return {
    ...state,
    error: state.error ? { ...state.error, details: { ...state.error.details } } : null,
    recent: state.recent.slice(),
  };
}

let activeLibrary: string | null = normalizeLibraryId(getActiveLibraryId());
let activeKey = libraryContextKey(activeLibrary);
const savedStates = new Map<string, EventsState>();

export const events = reactive<EventsState>(initialState(activeLibrary));

let retryTimer: ReturnType<typeof setTimeout> | null = null;
let retryResolve: (() => void) | null = null;
let activeLoop = 0;

function persistActive(): void {
  savedStates.set(activeKey, cloneState(events));
}

/** Make every read model stale; used after (re)connecting. */
export function invalidateAll(): void {
  events.generation += 1;
  events.assets += 1;
  events.collections += 1;
  events.sessions += 1;
  events.jobs += 1;
  events.approvals += 1;
  events.deliveries += 1;
  persistActive();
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

async function pollCycle(token: number): Promise<void> {
  events.inFlight = true;
  const libraryId = activeLibrary;
  // Impacts are coalesced per cycle so a burst of events re-reads each view once.
  const impact = emptyImpact();
  const supplemental = emptySupplementalImpact();
  try {
    for (let page = 0; page < MAX_PAGES_PER_CYCLE; page += 1) {
      const result = await api.eventsWatch(
        {
          after_seq: events.afterSeq,
          limit: PAGE_LIMIT,
          timeout_ms: page === 0 ? WATCH_TIMEOUT_MS : 0,
        },
        libraryId ?? undefined,
      );
      if (token !== activeLoop) return;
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
    if (token !== activeLoop) return;
    events.error = normalizeError(error);
  } finally {
    if (token === activeLoop) {
      events.inFlight = false;
      events.polls += 1;
      events.lastPollAt = new Date().toISOString();
      applyImpact(impact);
      applySupplementalImpact(supplemental);
      persistActive();
    }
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
    await pollCycle(token);
    if (!events.running || token !== activeLoop) return;
    // On transport errors retry from the same cursor after a short backoff.
    if (events.error) await waitBeforeRetry(POLL_INTERVAL_MS);
  }
}

function clearRetry(): void {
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

function stopLoop(persist = true): void {
  events.running = false;
  activeLoop += 1;
  clearRetry();
  if (persist) persistActive();
}

function beginLoop(): void {
  activeLoop += 1;
  const token = activeLoop;
  void watchLoop(token);
}

function beginFresh(target: string | null, fromSeq: number): void {
  activeLibrary = target;
  activeKey = libraryContextKey(target);
  const fresh = initialState(target);
  fresh.afterSeq = Math.max(0, fromSeq);
  fresh.latestSeq = Math.max(0, fromSeq);
  fresh.running = true;
  Object.assign(events, fresh);
  invalidateAll();
  beginLoop();
}

/**
 * Start following a library's stream from `fromSeq` (fresh state). Everything
 * read before this point is considered stale, so that library's views reload.
 */
export function startEvents(fromSeq: number, libraryId?: string | null): void {
  const target = normalizeLibraryId(libraryId !== undefined ? libraryId : getActiveLibraryId());
  stopLoop(true);
  beginFresh(target, fromSeq);
}

/**
 * Activates the event loop for a library. When the library has been watched
 * before its own cursor/epoch state is resumed (no cross-library merging);
 * otherwise a fresh stream starts at `fromSeq`.
 */
export function activateEventsLibrary(libraryId: string | null | undefined, fromSeq?: number): void {
  const target = normalizeLibraryId(libraryId);
  const key = libraryContextKey(target);
  stopLoop(true);
  activeLibrary = target;
  activeKey = key;
  const stored = savedStates.get(key);
  if (stored) {
    const restored = cloneState(stored);
    restored.running = true;
    restored.inFlight = false;
    restoreInto(restored);
    beginLoop();
    return;
  }
  beginFresh(target, fromSeq ?? 0);
}

/** Alias used by context switchers: resume the target library's loop. */
export function switchEventsLibrary(libraryId: string | null | undefined, fromSeq?: number): void {
  activateEventsLibrary(libraryId, fromSeq);
}

function restoreInto(state: EventsState): void {
  Object.assign(events, state);
}

export function stopEvents(): void {
  stopLoop(true);
}

/** Drops one library's loop state when the library is removed or workspace deleted. */
export function dropLibraryEvents(libraryId: string | null | undefined): void {
  const key = libraryContextKey(libraryId);
  savedStates.delete(key);
  if (key === activeKey) {
    stopLoop(false);
    Object.assign(events, initialState(activeLibrary));
  }
}

/** Test/diagnostic view of a saved library cursor without switching loops. */
export function getLibraryEventsState(libraryId: string | null | undefined): EventsState | null {
  const key = libraryContextKey(libraryId);
  if (key === activeKey) return cloneState(events);
  const stored = savedStates.get(key);
  return stored ? cloneState(stored) : null;
}

export function activeEventsLibraryId(): string | null {
  return activeLibrary;
}

/** Fetch a library's current tail position when `server.info` does not carry it. */
export async function latestEventSeq(libraryId?: string | null): Promise<number> {
  const target = normalizeLibraryId(libraryId !== undefined ? libraryId : activeLibrary);
  const result = await api.eventsRead({ after_seq: 0, limit: 1 }, target ?? undefined);
  return result.latest_seq;
}
