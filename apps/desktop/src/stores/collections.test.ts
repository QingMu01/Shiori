import assert from "node:assert/strict";
import { test } from "node:test";

import { api } from "../core/api.ts";
import type { CollectionsListResult } from "../core/types/index.ts";
import {
  activateCollectionsLibrary,
  collections,
  loadCollections,
  resetCollections,
} from "./collections.ts";

function result(name: string): CollectionsListResult {
  return {
    collections: [
      {
        collection_id: `${name}-collection`,
        name,
        revision: 1,
        member_count: 0,
        created_at: "2026-12-30T00:00:00Z",
        updated_at: "2026-12-30T00:00:00Z",
      },
    ],
  };
}

test("collections cache is namespaced per library and reset only clears the target library", async () => {
  const original = api.collectionsList;
  const calls: Array<string | undefined> = [];
  api.collectionsList = async (_params: Record<string, unknown> = {}, libraryId?: string) => {
    calls.push(libraryId);
    return result(libraryId ?? "none");
  };
  try {
    resetCollections();
    activateCollectionsLibrary("lib-a");
    await loadCollections();
    assert.deepEqual(calls, ["lib-a"]);
    assert.equal(collections.items[0]?.name, "lib-a");

    activateCollectionsLibrary("lib-b");
    assert.deepEqual(collections.items, [], "switching libraries does not show another library's collections");
    await loadCollections();
    assert.deepEqual(calls, ["lib-a", "lib-b"]);
    assert.equal(collections.items[0]?.name, "lib-b");

    activateCollectionsLibrary("lib-a");
    await loadCollections();
    assert.equal(calls.length, 2, "lib-a is still cached");
    assert.equal(collections.items[0]?.name, "lib-a");

    resetCollections("lib-a");
    assert.deepEqual(collections.items, []);
    activateCollectionsLibrary("lib-b");
    await loadCollections();
    assert.equal(calls.length, 2, "resetting lib-a keeps lib-b cached");
    activateCollectionsLibrary("lib-a");
    await loadCollections();
    assert.deepEqual(calls, ["lib-a", "lib-b", "lib-a"]);
  } finally {
    resetCollections();
    api.collectionsList = original;
  }
});
