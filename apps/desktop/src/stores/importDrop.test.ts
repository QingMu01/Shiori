import assert from "node:assert/strict";
import { test } from "node:test";

import {
  clearImportDrop,
  importDrop,
  queueImportDropPaths,
  setImportDragging,
  takeImportDropPaths,
} from "./importDrop.ts";

test("dropped paths are queued in order with blanks and duplicates removed", () => {
  clearImportDrop();
  assert.equal(queueImportDropPaths([" /a/one.png ", "", "  ", "/a/two.PNG"]), 2);
  assert.equal(queueImportDropPaths(["/a/one.png", "/a/three.png", "/a/three.png"]), 1);
  assert.deepEqual(importDrop.pendingPaths, ["/a/one.png", "/a/two.PNG", "/a/three.png"]);

  assert.deepEqual(takeImportDropPaths(), ["/a/one.png", "/a/two.PNG", "/a/three.png"]);
  assert.deepEqual(importDrop.pendingPaths, []);
  assert.deepEqual(takeImportDropPaths(), []);
});

test("drag state can be toggled and cleared with pending paths", () => {
  clearImportDrop();
  setImportDragging(true);
  assert.equal(importDrop.dragging, true);
  queueImportDropPaths(["/a/one.png"]);
  clearImportDrop();
  assert.equal(importDrop.dragging, false);
  assert.deepEqual(importDrop.pendingPaths, []);
});
