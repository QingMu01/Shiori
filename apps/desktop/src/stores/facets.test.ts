import assert from "node:assert/strict";
import { test } from "node:test";

import { api } from "../core/api.ts";
import type { FacetsListResult } from "../core/types/index.ts";
import { events } from "./events.ts";
import { activateFacetsLibrary, facets, loadFacets, resetFacets } from "./facets.ts";

function result(...names: string[]): FacetsListResult {
  return {
    fields: names.map((name) => ({
      name,
      value_type: "string",
      values: [{ value: `${name}-1`, aliases: [], count: 1 }],
      unknown_count: 0,
    })),
    index_generation: 1,
  };
}

test("facets load once, cache per event generation and share in-flight calls", async () => {
  const original = api.facetsList;
  let calls = 0;
  let lastParams: Record<string, unknown> | null = null;
  api.facetsList = async (params: Record<string, unknown> = {}) => {
    calls += 1;
    lastParams = params;
    return result(...((params.fields as string[] | undefined) ?? []));
  };
  try {
    resetFacets();
    events.assets = 10;
    events.collections = 4;

    // First call and a concurrent mount share one request for both fields.
    await Promise.all([loadFacets(), loadFacets()]);
    assert.equal(calls, 1);
    assert.deepEqual(lastParams, { fields: ["tags", "series", "category"] });
    assert.deepEqual(
      facets.fields?.map((field) => field.name),
      ["tags", "series", "category"],
    );

    // Same generations: cache hit, no request.
    await loadFacets();
    assert.equal(calls, 1);

    // Asset generation changes: refetch.
    events.assets += 1;
    await loadFacets();
    assert.equal(calls, 2);

    // Collection generation changes: refetch.
    events.collections += 1;
    await loadFacets();
    assert.equal(calls, 3);

    // Switching libraries clears the cache so the next mount refetches.
    resetFacets();
    assert.equal(facets.fields, null);
    await loadFacets();
    assert.equal(calls, 4);
  } finally {
    resetFacets();
    api.facetsList = original;
  }
});

test("a newer event generation is not swallowed by a slow in-flight request", async () => {
  const original = api.facetsList;
  let calls = 0;
  let releaseFirst: (() => void) | null = null;
  api.facetsList = async (params: Record<string, unknown> = {}) => {
    calls += 1;
    const fields = (params.fields as string[] | undefined) ?? [];
    if (calls === 1) {
      return new Promise<FacetsListResult>((resolve) => {
        releaseFirst = () => resolve(result(...fields));
      });
    }
    return result(...fields);
  };
  try {
    resetFacets();
    events.assets = 20;
    events.collections = 2;
    const first = loadFacets();
    events.assets = 21;
    const second = loadFacets();
    releaseFirst?.();
    await Promise.all([first, second]);
    assert.equal(calls, 2, "latest event generation triggers a follow-up request");
    // A later call for the same generation is a cache hit.
    await loadFacets();
    assert.equal(calls, 2);
  } finally {
    resetFacets();
    api.facetsList = original;
  }
});


test("facets cache is namespaced per library and reset only clears the target library", async () => {
  const original = api.facetsList;
  const calls: Array<{ libraryId: string | undefined; fields: string[] | undefined }> = [];
  api.facetsList = async (params: Record<string, unknown> = {}, libraryId?: string) => {
    const fields = (params.fields as string[] | undefined) ?? [];
    calls.push({ libraryId, fields });
    return result(...fields);
  };
  try {
    resetFacets();
    events.assets = 50;
    events.collections = 5;
    activateFacetsLibrary("lib-a");
    await loadFacets();
    assert.equal(calls.length, 1);
    assert.equal(calls[0].libraryId, "lib-a");
    assert.equal(facets.fields?.length, 3);

    activateFacetsLibrary("lib-b");
    assert.equal(facets.fields, null, "switching to an uncached library does not show another library's facets");
    await loadFacets();
    assert.equal(calls.length, 2);
    assert.equal(calls[1].libraryId, "lib-b");

    // Both libraries cache their own response.
    activateFacetsLibrary("lib-a");
    await loadFacets();
    activateFacetsLibrary("lib-b");
    await loadFacets();
    assert.equal(calls.length, 2);

    // Resetting lib-a keeps lib-b cached.
    resetFacets("lib-a");
    activateFacetsLibrary("lib-b");
    await loadFacets();
    assert.equal(calls.length, 2);
    activateFacetsLibrary("lib-a");
    await loadFacets();
    assert.equal(calls.length, 3);
    assert.equal(calls[2].libraryId, "lib-a");
  } finally {
    resetFacets();
    api.facetsList = original;
  }
});
