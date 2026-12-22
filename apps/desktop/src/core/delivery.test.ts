import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildExportItems,
  buildExportParams,
  buildExportSpec,
  buildSaveAsParams,
  buildSaveAsSelection,
  buildSaveAsTiming,
  emptySaveAsMetadataForm,
  parseDurationList,
  parseFrameKeys,
  parseIdList,
  parsePivot,
} from "./delivery.ts";

test("ID and frame-key lists split on commas and newlines, dropping blanks", () => {
  assert.deepEqual(parseIdList(" a, b\n\nc，d "), ["a", "b", "c", "d"]);
  assert.deepEqual(parseFrameKeys("f00, f01\nf02"), ["f00", "f01", "f02"]);
});

test("duration lists accept only positive integer milliseconds", () => {
  assert.deepEqual(parseDurationList("100, 150\n200"), { values: [100, 150, 200], invalid: false });
  assert.deepEqual(parseDurationList(""), { values: [], invalid: false });
  assert.equal(parseDurationList("100, abc").invalid, true);
  assert.equal(parseDurationList("0").invalid, true);
  assert.equal(parseDurationList("12.5").invalid, true);
});

test("pivot requires both integer coordinates", () => {
  assert.deepEqual(parsePivot("", ""), {});
  assert.equal(parsePivot("1", "").error !== undefined, true);
  assert.equal(parsePivot("1", "2.5").error !== undefined, true);
  assert.deepEqual(parsePivot("-3", "4"), { pivot: { x: -3, y: 4 } });
});

test("export specs omit selection for source_files and encode each frames scope", () => {
  assert.deepEqual(buildExportSpec("source_files", "sequence", "default", "f00"), {
    mode: "source_files",
    format: "png",
  });
  assert.deepEqual(buildExportSpec("frames", "sequence", "run", "f00"), {
    mode: "frames",
    format: "png",
    selection: { scope: "sequence", sequence: "run" },
  });
  assert.deepEqual(buildExportSpec("frames", "sequence", "  ", ""), {
    mode: "frames",
    format: "png",
    selection: { scope: "sequence" },
  });
  assert.deepEqual(buildExportSpec("frames", "frames", "", "f00, f01"), {
    mode: "frames",
    format: "png",
    selection: { scope: "frames", frame_keys: ["f00", "f01"] },
  });
  assert.deepEqual(buildExportSpec("frames", "all", "ignored", "ignored"), {
    mode: "frames",
    format: "png",
    selection: { scope: "all" },
  });
});

test("export items attach version_id only for a single asset", () => {
  assert.deepEqual(buildExportItems(["a"], "v1"), [{ asset_id: "a", version_id: "v1" }]);
  assert.deepEqual(buildExportItems(["a", "b"], "v1"), [{ asset_id: "a" }, { asset_id: "b" }]);
  assert.deepEqual(buildExportItems(["a"], ""), [{ asset_id: "a" }]);
});

test("export params carry target_dir and include relative_dir only when provided", () => {
  const params = buildExportParams({
    targetDir: " /tmp/out ",
    relativeDir: " game/art ",
    mode: "frames",
    scope: "frames",
    sequence: "",
    frameKeys: "f00\nf01",
    assetIdsText: "asset-a",
    versionId: "v1",
  });
  assert.deepEqual(params, {
    target_dir: "/tmp/out",
    relative_dir: "game/art",
    spec: { mode: "frames", format: "png", selection: { scope: "frames", frame_keys: ["f00", "f01"] } },
    items: [{ asset_id: "asset-a", version_id: "v1" }],
  });
  const minimal = buildExportParams({
    targetDir: "/tmp/out",
    relativeDir: "",
    mode: "source_files",
    scope: "sequence",
    sequence: "",
    frameKeys: "",
    assetIdsText: "asset-a",
    versionId: "",
  });
  assert.equal("relative_dir" in minimal, false);
  assert.deepEqual(minimal.items, [{ asset_id: "asset-a" }]);
});

const timingBase = {
  fpsText: "",
  durationsText: "",
  loop: true,
  pivotX: "",
  pivotY: "",
};

test("save-as timing supports inherit, fps and per-frame durations", () => {
  assert.deepEqual(buildSaveAsTiming({ ...timingBase, mode: "inherit" }), {});
  assert.deepEqual(buildSaveAsTiming({ ...timingBase, mode: "fps", fpsText: "12", pivotX: "8", pivotY: "16" }), {
    timing: { fps: 12, loop: true, pivot: { x: 8, y: 16 } },
  });
  assert.deepEqual(buildSaveAsTiming({ ...timingBase, mode: "durations", durationsText: "100, 200", loop: false }), {
    timing: { frame_durations_ms: [100, 200], loop: false },
  });
  assert.equal(buildSaveAsTiming({ ...timingBase, mode: "fps", fpsText: "0" }).error !== undefined, true);
  assert.equal(buildSaveAsTiming({ ...timingBase, mode: "durations", durationsText: "bad" }).error !== undefined, true);
  assert.equal(buildSaveAsTiming({ ...timingBase, mode: "fps", fpsText: "12", pivotX: "1" }).error !== undefined, true);
});

test("save-as selections encode scope and disallow timing outside frames", () => {
  const base = {
    scope: "sequence",
    sequence: " run ",
    frameKeys: "",
    mode: "inherit" as const,
    fpsText: "12",
    durationsText: "100",
    loop: false,
    pivotX: "x",
    pivotY: "",
  };
  assert.deepEqual(buildSaveAsSelection(base), { selection: { scope: "sequence", sequence: "run" } });
  assert.deepEqual(buildSaveAsSelection({ ...base, scope: "all" }), { selection: { scope: "all" } });
  assert.deepEqual(
    buildSaveAsSelection({ ...base, scope: "frames", frameKeys: "f00, f01", mode: "fps", pivotX: "", pivotY: "" }),
    {
      selection: {
        scope: "frames",
        frame_keys: ["f00", "f01"],
        timing: { fps: 12, loop: false },
      },
    },
  );
  assert.equal(buildSaveAsSelection({ ...base, scope: "frames", frameKeys: "" }).error !== undefined, true);
});

function saveAsForm() {
  return {
    assetId: "asset-1",
    versionId: "",
    scope: "all",
    sequence: "",
    frameKeys: "",
    timingMode: "inherit" as const,
    fps: "",
    durations: "",
    loop: false,
    pivotX: "",
    pivotY: "",
    placement: "/derived",
    metadata: emptySaveAsMetadataForm(),
    deliveryId: "",
    deliveryItemIndex: "",
  };
}

test("save-as params include optional placement, metadata and delivery pair", () => {
  const values = saveAsForm();
  values.metadata = { ...values.metadata, title: "派生标题", tags: "a, b", applicableScenes: "场景一\n场景二" };
  const built = buildSaveAsParams(values);
  assert.equal(built.error, undefined);
  assert.deepEqual(built.params, {
    asset_id: "asset-1",
    selection: { scope: "all" },
    placement: { path: "/derived" },
    metadata: {
      title: "派生标题",
      applicable_scenes: ["场景一", "场景二"],
      tags: ["a", "b"],
    },
  });

  const withDelivery = buildSaveAsParams({
    ...values,
    placement: "",
    metadata: emptySaveAsMetadataForm(),
    versionId: "v2",
    scope: "sequence",
    deliveryId: "delivery-1",
    deliveryItemIndex: "0",
  });
  assert.deepEqual(withDelivery.params, {
    asset_id: "asset-1",
    version_id: "v2",
    selection: { scope: "sequence" },
    delivery_id: "delivery-1",
    delivery_item_index: 0,
  });
});

test("save-as validates required asset and delivery pairing locally", () => {
  const values = saveAsForm();
  assert.equal(buildSaveAsParams({ ...values, assetId: " " }).error !== undefined, true);
  assert.equal(buildSaveAsParams({ ...values, deliveryId: "delivery-1" }).error !== undefined, true);
  assert.equal(buildSaveAsParams({ ...values, deliveryItemIndex: "0" }).error !== undefined, true);
  assert.equal(buildSaveAsParams({ ...values, deliveryId: "delivery-1", deliveryItemIndex: "-1" }).error !== undefined, true);
  assert.equal(buildSaveAsParams({ ...values, scope: "frames", frameKeys: "" }).error !== undefined, true);
  assert.equal(buildSaveAsParams({ ...values, scope: "unknown" }).error !== undefined, true);
});
