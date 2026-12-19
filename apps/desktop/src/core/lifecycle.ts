/**
 * Pure helpers for the desktop Core lifecycle form. Absolute-path, overlap
 * and process rules belong to the Rust bridge and Core; this module only
 * rejects an empty library directory before invoking the bridge.
 */

import { makeError } from "./transport.ts";

export interface CoreStartInput {
  libraryDir: string;
  runtimeDir?: string;
}

export function validateCoreStartInput(libraryDir: string, runtimeDir: string): CoreStartInput {
  const library = libraryDir.trim();
  if (!library) {
    throw makeError("invalid_request", "请填写库目录（library_dir）。", {
      field: "library_dir",
      reason: "missing_field",
    });
  }
  const runtime = runtimeDir.trim();
  return runtime ? { libraryDir: library, runtimeDir: runtime } : { libraryDir: library };
}
