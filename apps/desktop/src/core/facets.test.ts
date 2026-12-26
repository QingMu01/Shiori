import assert from "node:assert/strict";
import { test } from "node:test";

import {
  facetsCacheIsFresh,
  libraryFacetsParams,
  mergeFacetFields,
} from "./facets.ts";
import type { FacetField } from "./types/index.ts";

function field(name: string, values: string[] = []): FacetField {
  return {
    name,
    value_type: "string",
    values: values.map((value) => ({ value, aliases: [], count: 1 })),
    unknown_count: 0,
  };
}

test("library facets request tags, series and category in one call", () => {
  assert.deepEqual(libraryFacetsParams(), { fields: ["tags", "series", "category"] });
});

test("facet cache freshness follows asset and collection generations", () => {
  const entry = { stamp: { assets: 3, collections: 1 }, fields: [field("tags")] };
  assert.equal(facetsCacheIsFresh(null, { assets: 3, collections: 1 }), false);
  assert.equal(facetsCacheIsFresh(entry, { assets: 3, collections: 1 }), true);
  assert.equal(facetsCacheIsFresh(entry, { assets: 4, collections: 1 }), false);
  assert.equal(facetsCacheIsFresh(entry, { assets: 3, collections: 2 }), false);
});

test("merging facet fields replaces incoming names and keeps the rest", () => {
  const current = [field("tags", ["old"]), field("other", ["keep"])];
  const merged = mergeFacetFields(current, [field("tags", ["new"]), field("series", ["s1"])]);
  assert.deepEqual(
    merged.map((item) => [item.name, item.values.map((value) => value.value)]),
    [
      ["other", ["keep"]],
      ["tags", ["new"]],
      ["series", ["s1"]],
    ],
  );
  assert.deepEqual(mergeFacetFields(null, [field("tags")]), [field("tags")]);
});
