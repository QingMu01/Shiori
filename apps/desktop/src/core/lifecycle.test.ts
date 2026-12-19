import assert from "node:assert/strict";
import { test } from "node:test";

import { validateCoreStartInput } from "./lifecycle.ts";
import { normalizeError } from "./transport.ts";

test("start form requires a non-empty library directory", () => {
  assert.throws(
    () => validateCoreStartInput("   ", "/run/user/1000/shiori"),
    (error: unknown) => {
      const apiError = normalizeError(error);
      return (
        apiError.code === "invalid_request" &&
        apiError.details.field === "library_dir" &&
        apiError.details.reason === "missing_field"
      );
    },
  );
});

test("start form trims paths and omits a blank runtime directory", () => {
  assert.deepEqual(validateCoreStartInput("  /srv/shiori/library  ", "   "), {
    libraryDir: "/srv/shiori/library",
  });
  assert.deepEqual(validateCoreStartInput(" /srv/shiori/library ", " /run/user/1000/shiori "), {
    libraryDir: "/srv/shiori/library",
    runtimeDir: "/run/user/1000/shiori",
  });
});
