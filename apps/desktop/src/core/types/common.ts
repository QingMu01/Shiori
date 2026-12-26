/**
 * Hand-written mirrors of the Core API DTOs this window uses
 * (docs/contracts/core-api.md v0.21). Optional fields are absent, not null.
 *
 * Enum unions list the values known today; Core may add values within the same
 * API version, so every display helper takes the raw string and falls back to
 * showing it instead of failing to decode.
 */

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

export type JsonObject = { [key: string]: JsonValue };

/** Loosely typed request params; the thin API layer passes them to Core as-is. */
export type Params = object;

export interface ApiError {
  code: string;
  message: string;
  retryable: boolean;
  details: JsonObject;
}
