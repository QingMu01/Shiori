/**
 * Hand-written mirrors of the Core API DTOs this window uses
 * (docs/contracts/core-api.md). Optional fields are absent, not null.
 *
 * The mirrors are split by API family (one file per family, mirroring the
 * `shiori-api` `methods/` layout) and re-exported here, so callers keep
 * importing every DTO from `core/types`.
 */

export * from "./common.ts";
export * from "./enums.ts";
export * from "./server.ts";
export * from "./events.ts";
export * from "./assets.ts";
export * from "./search.ts";
export * from "./preview.ts";
export * from "./import.ts";
export * from "./jobs.ts";
export * from "./delivery.ts";
export * from "./saveAs.ts";
export * from "./approvals.ts";
export * from "./backup.ts";
export * from "./collections.ts";
export * from "./analysis.ts";
export * from "./admin.ts";
export * from "./trash.ts";
export * from "./desktop.ts";
export * from "./collab.ts";
