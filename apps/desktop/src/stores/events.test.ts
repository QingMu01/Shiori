import assert from "node:assert/strict";
import { test } from "node:test";

import { api } from "../core/api.ts";
import type { EventsWatchResult } from "../core/types/index.ts";
import {
  activateEventsLibrary,
  events,
  getLibraryEventsState,
  startEvents,
  stopEvents,
} from "./events.ts";

function page(
  partial: Partial<EventsWatchResult> & { events: EventsWatchResult["events"]; stream_epoch: number },
): EventsWatchResult {
  const last = partial.events.length > 0 ? partial.events[partial.events.length - 1].seq : 0;
  return {
    next_seq: last,
    latest_seq: last,
    oldest_available_seq: 1,
    has_more: false,
    gap: false,
    timed_out: false,
    ...partial,
  };
}

function event(seq: number, event_type: string): EventsWatchResult["events"][number] {
  return { seq, event_type, at: "2026-12-24T00:00:00Z", data: {} };
}

async function waitFor(predicate: () => boolean, label: string): Promise<void> {
  const deadline = Date.now() + 2000;
  while (!predicate()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

interface PendingWatch {
  afterSeq: number;
  timeoutMs: number | undefined;
  libraryId: string | null | undefined;
  resolved?: boolean;
  resolve: (result: EventsWatchResult) => void;
}

test("events store long-polls with dedupe, epoch reset and reconnect reset", async () => {
  const originalWatch = api.eventsWatch;
  const pending: PendingWatch[] = [];
  api.eventsWatch = (params: { after_seq?: number; timeout_ms?: number }, libraryId?: string) =>
    new Promise<EventsWatchResult>((resolve) => {
      pending.push({
        afterSeq: params.after_seq ?? 0,
        timeoutMs: params.timeout_ms,
        libraryId,
        resolve,
      });
    });

  let served = 0;
  async function serve(result: EventsWatchResult, label: string): Promise<void> {
    await waitFor(() => pending.length > served, `watch call for ${label}`);
    const call = pending[served];
    served += 1;
    call.resolve(result);
    await waitFor(() => events.polls >= served, `poll ${served} (${label})`);
  }

  try {
    startEvents(5);

    // First page adopts epoch 0 and delivers seq 6; the request used the cursor.
    await serve(
      page({ events: [event(6, "asset.metadata_updated")], next_seq: 6, latest_seq: 6, stream_epoch: 0 }),
      "first page",
    );
    assert.equal(pending[0].afterSeq, 5);
    assert.equal(pending[0].timeoutMs, 5000);
    const baseGeneration = events.generation;
    const baseAssets = events.assets;
    assert.deepEqual(events.recent.map((item) => item.seq), [6]);
    assert.equal(events.streamEpoch, 0);
    assert.equal(events.afterSeq, 6);
    assert.equal(events.gapCount, 0);

    // Reconnect duplicate: seq 6 arrives again, seq 7 is new and deduped by seq.
    await serve(
      page({
        events: [event(6, "asset.metadata_updated"), event(7, "asset.metadata_merged")],
        next_seq: 7,
        latest_seq: 7,
        stream_epoch: 0,
      }),
      "dedupe page",
    );
    assert.equal(pending[1].afterSeq, 6);
    assert.deepEqual(events.recent.map((item) => item.seq), [6, 7]);
    assert.equal(events.gapCount, 0);
    assert.equal(events.generation, baseGeneration);

    // Restore bumps the epoch; sequence numbers continue but every view goes stale.
    await serve(
      page({ events: [event(8, "library.restored")], next_seq: 8, latest_seq: 8, stream_epoch: 1 }),
      "epoch reset",
    );
    assert.equal(pending[2].afterSeq, 7);
    assert.equal(events.streamEpoch, 1);
    assert.equal(events.gapCount, 1);
    assert.equal(events.generation, baseGeneration + 1);
    assert.ok(events.assets > baseAssets);
    assert.ok(events.sessions > 0);
    assert.ok(events.approvals > 0);
    assert.ok(events.deliveries > 0);

    // A different stream with a lower tail is treated as a reconnect reset.
    await serve(
      page({
        events: [event(1, "asset.created"), event(2, "asset.created")],
        next_seq: 2,
        latest_seq: 2,
        stream_epoch: 2,
      }),
      "reconnect reset",
    );
    assert.equal(pending[3].afterSeq, 8);
    assert.equal(events.streamEpoch, 2);
    assert.equal(events.gapCount, 2);
    assert.equal(events.afterSeq, 2);
    assert.deepEqual(events.recent.map((item) => item.seq), [6, 7, 8, 1, 2]);

    // An idle page leaves the cursor untouched.
    await serve(
      page({ events: [], next_seq: 2, latest_seq: 2, stream_epoch: 2, timed_out: true }),
      "idle page",
    );
    assert.equal(pending[4].afterSeq, 2);
    assert.equal(pending[4].timeoutMs, 5000);
    assert.equal(events.afterSeq, 2);
    assert.equal(events.gapCount, 2);
  } finally {
    stopEvents();
    api.eventsWatch = originalWatch;
  }
});


test("event cursors and epochs are isolated per library without merging sequences", async () => {
  const originalWatch = api.eventsWatch;
  const pending: PendingWatch[] = [];
  api.eventsWatch = (params: { after_seq?: number; timeout_ms?: number }, libraryId?: string) =>
    new Promise<EventsWatchResult>((resolve) => {
      pending.push({
        afterSeq: params.after_seq ?? 0,
        timeoutMs: params.timeout_ms,
        libraryId,
        resolve: (result) => {
          const entry = pending.find((item) => item.resolve === resolve);
          if (entry) entry.resolved = true;
          resolve(result);
        },
      });
    });
  function resolveWatch(entry: PendingWatch, result: EventsWatchResult): void {
    entry.resolved = true;
    entry.resolve(result);
  }
  async function waitWatch(
    libraryId: string,
    predicate: (entry: PendingWatch) => boolean,
    label: string,
  ): Promise<PendingWatch> {
    let found: PendingWatch | undefined;
    await waitFor(() => {
      found = pending.find(
        (entry) => !entry.resolved && entry.libraryId === libraryId && predicate(entry),
      );
      return found !== undefined;
    }, label);
    return found as PendingWatch;
  }
  try {
    // Library A starts at seq 5 and receives seq 6.
    activateEventsLibrary("lib-a", 5);
    const firstA = await waitWatch("lib-a", (entry) => entry.afterSeq === 5, "lib-a start");
    resolveWatch(
      firstA,
      page({ events: [event(6, "asset.created")], next_seq: 6, latest_seq: 6, stream_epoch: 0 }),
    );
    await waitFor(() => getLibraryEventsState("lib-a")?.afterSeq === 6, "lib-a cursor 6");

    // A stale lib-a long poll is still in flight when the context switches.
    const staleA = await waitWatch("lib-a", (entry) => entry.afterSeq === 6, "lib-a second poll");

    // Switching to library B does not reuse A's cursor or deliver A's events.
    activateEventsLibrary("lib-b", 20);
    const firstB = await waitWatch("lib-b", (entry) => entry.afterSeq === 20, "lib-b start");
    assert.deepEqual(events.recent, []);
    resolveWatch(
      firstB,
      page({ events: [event(21, "asset.created")], next_seq: 21, latest_seq: 21, stream_epoch: 3 }),
    );
    await waitFor(() => getLibraryEventsState("lib-b")?.afterSeq === 21, "lib-b cursor 21");
    assert.equal(getLibraryEventsState("lib-b")?.streamEpoch, 3);

    // Resolving the stale library A poll must not pollute B.
    resolveWatch(
      staleA,
      page({ events: [event(7, "asset.created")], next_seq: 7, latest_seq: 7, stream_epoch: 0 }),
    );
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(getLibraryEventsState("lib-b")?.afterSeq, 21);
    assert.deepEqual(events.recent.map((item) => item.seq), [21]);

    // Returning to A resumes its own cursor and epoch.
    activateEventsLibrary("lib-a");
    const resumeA = await waitWatch("lib-a", (entry) => entry.afterSeq === 6, "lib-a resume");
    assert.deepEqual(events.recent.map((item) => item.seq), [6]);
    resolveWatch(
      resumeA,
      page({
        events: [event(6, "asset.created"), event(7, "asset.created")],
        next_seq: 7,
        latest_seq: 7,
        stream_epoch: 0,
      }),
    );
    await waitFor(() => getLibraryEventsState("lib-a")?.afterSeq === 7, "lib-a cursor 7");
    assert.deepEqual(events.recent.map((item) => item.seq), [6, 7]);
    assert.equal(getLibraryEventsState("lib-b")?.afterSeq, 21);
  } finally {
    stopEvents();
    api.eventsWatch = originalWatch;
  }
});
