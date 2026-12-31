import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildBridgeBody,
  buildBridgeRequest,
  buildCoreRestartArgs,
  buildCoreStartArgs,
  buildCoreStatusArgs,
  buildCoreStopArgs,
  buildInvokeArgs,
  getActiveLibraryId,
  setActiveLibraryId,
  coreRequest,
  coreRestart,
  coreStart,
  coreStop,
  desktopInvoke,
  desktopTransportAvailable,
  detectTransport,
  isCapabilityMissing,
  isTransportError,
  lifecycleTransportError,
  makeError,
  newIdempotencyKey,
  normalizeError,
  onTransportFailure,
  transportKind,
} from "./transport.ts";

test("the transport is chosen from the runtime signals", () => {
  assert.equal(detectTransport({ tauri: true, dev: true, devBridge: true }), "tauri");
  assert.equal(detectTransport({ tauri: false, dev: true, devBridge: true }), "dev-bridge");
  assert.equal(detectTransport({ tauri: false, dev: false, devBridge: true }), "none");
  assert.equal(detectTransport({ tauri: false, dev: true, devBridge: false }), "none");
  // Outside a browser (unit tests) there is no transport at all.
  assert.equal(transportKind, "none");
});

test("Tauri command arguments use camelCase keys and explicit defaults", () => {
  const args = buildInvokeArgs({ method: "assets.search", params: { query: "爆发" } });
  assert.deepEqual(args, {
    method: "assets.search",
    params: { query: "爆发" },
    idempotencyKey: null,
    libraryId: null,
  });
  const withKey = buildInvokeArgs({
    method: "assets.update_metadata",
    params: { items: [] },
    idempotencyKey: "ui.assets.update_metadata.abc",
  });
  assert.equal(withKey.idempotencyKey, "ui.assets.update_metadata.abc");
  assert.deepEqual(buildInvokeArgs({ method: "server.info" }).params, {});
  assert.equal(buildInvokeArgs({ method: "server.info" }).libraryId, null);
});

test("the active library context is attached to requests and explicit targets win", () => {
  try {
    setActiveLibraryId(" lib-active ");
    assert.equal(getActiveLibraryId(), "lib-active");
    assert.equal(buildInvokeArgs({ method: "assets.search" }).libraryId, "lib-active");
    assert.equal(
      buildInvokeArgs({ method: "assets.search", libraryId: "lib-target" }).libraryId,
      "lib-target",
    );
    assert.equal(buildInvokeArgs({ method: "assets.search", libraryId: null }).libraryId, null);
    const body = JSON.parse(buildBridgeBody({ method: "events.watch", params: { after_seq: 0 } })) as Record<string, unknown>;
    assert.equal(body.library_id, "lib-active");
  } finally {
    setActiveLibraryId(null);
  }
});

test("the dev bridge body uses Core wire field names and omits an absent key", () => {
  setActiveLibraryId(null);
  assert.deepEqual(JSON.parse(buildBridgeBody({ method: "events.read", params: { after_seq: 3 } })), {
    method: "events.read",
    params: { after_seq: 3 },
  });
  assert.deepEqual(JSON.parse(buildBridgeBody({ method: "server.info" })), {
    method: "server.info",
    params: {},
  });
  const keyed = JSON.parse(
    buildBridgeBody({ method: "assets.update_metadata", params: { a: 1 }, idempotencyKey: "k-1" }),
  ) as Record<string, unknown>;
  assert.equal(keyed.idempotency_key, "k-1");
  assert.equal("idempotencyKey" in keyed, false);
});

test("the dev bridge request is a JSON POST to the relay endpoint", () => {
  const { url, init } = buildBridgeRequest({ method: "jobs.list", params: { limit: 5 } });
  assert.equal(url, "/__core");
  assert.equal(init.method, "POST");
  assert.deepEqual(init.headers, { "Content-Type": "application/json" });
  assert.equal(init.body, '{"method":"jobs.list","params":{"limit":5}}');
});

test("normalizeError keeps Core's error shape and wraps everything else", () => {
  const coreError = makeError("stale_revision", "metadata revision changed", { reason: "x" });
  coreError.retryable = true;
  assert.deepEqual(normalizeError(coreError), coreError);
  assert.deepEqual(normalizeError({ code: "internal", message: "bare" }), {
    code: "internal",
    message: "bare",
    retryable: false,
    details: {},
  });
  assert.deepEqual(normalizeError(new Error("boom")), makeError("internal", "boom"));
  assert.deepEqual(normalizeError("plain"), makeError("internal", "plain"));
  assert.equal(normalizeError(undefined).code, "internal");
});

test("capability gaps and transport failures are recognised by code and reason", () => {
  assert.equal(isCapabilityMissing(makeError("internal", "x", { reason: "not_implemented" })), true);
  assert.equal(isCapabilityMissing(makeError("invalid_request", "x", { reason: "unknown_method" })), true);
  assert.equal(isCapabilityMissing(makeError("internal", "x", { reason: "other" })), false);
  assert.equal(isTransportError(makeError("internal", "x", { reason: "transport_error" })), true);
  assert.equal(isTransportError(makeError("unauthenticated", "x", { reason: "not_connected" })), true);
  assert.equal(isTransportError(makeError("internal", "x", { reason: "not_implemented" })), false);
});

test("idempotency keys use only characters Core accepts and are unique", () => {
  const first = newIdempotencyKey("assets.update_metadata");
  const second = newIdempotencyKey("assets.update_metadata");
  assert.match(first, /^[A-Za-z0-9._:-]{1,128}$/);
  assert.match(newIdempotencyKey("weird method/with spaces"), /^[A-Za-z0-9._:-]{1,128}$/);
  assert.notEqual(first, second);
  assert.ok(first.startsWith("ui.assets.update_metadata."));
});

test("requests outside the whitelist never reach a transport", async () => {
  await assert.rejects(
    () => coreRequest({ method: "admin.shutdown" as never, params: {} }),
    (error: unknown) => {
      const apiError = normalizeError(error);
      return apiError.code === "invalid_request" && apiError.details.reason === "method_not_allowed";
    },
  );
});

test("without a transport requests fail as transport errors and notify listeners", async () => {
  const seen: unknown[] = [];
  const off = onTransportFailure((error) => seen.push(error));
  try {
    await assert.rejects(
      () => coreRequest({ method: "server.info" }),
      (error: unknown) => normalizeError(error).details.reason === "no_transport",
    );
    assert.equal(seen.length, 1);
  } finally {
    off();
  }
  await assert.rejects(() => coreRequest({ method: "server.info" }));
  assert.equal(seen.length, 1);
});

test("lifecycle invoke arguments trim paths and send null for omitted fields", () => {
  assert.deepEqual(buildCoreStartArgs("  /srv/shiori/library  ", "  /run/user/1000/shiori "), {
    libraryDir: "/srv/shiori/library",
    runtimeDir: "/run/user/1000/shiori",
    libraryId: null,
  });
  assert.deepEqual(buildCoreStartArgs(" /srv/shiori/library ", "   "), {
    libraryDir: "/srv/shiori/library",
    runtimeDir: null,
    libraryId: null,
  });
  assert.deepEqual(buildCoreStartArgs(null, undefined, " lib-1 "), {
    libraryDir: null,
    runtimeDir: null,
    libraryId: "lib-1",
  });
  assert.deepEqual(buildCoreRestartArgs(), { libraryDir: null, runtimeDir: null, libraryId: null });
  assert.deepEqual(buildCoreRestartArgs(" /lib ", " /run "), {
    libraryDir: "/lib",
    runtimeDir: "/run",
    libraryId: null,
  });
  assert.deepEqual(buildCoreRestartArgs("", "  "), { libraryDir: null, runtimeDir: null, libraryId: null });
  assert.deepEqual(buildCoreRestartArgs(undefined, undefined, "lib-2"), {
    libraryDir: null,
    runtimeDir: null,
    libraryId: "lib-2",
  });
  assert.deepEqual(buildCoreStopArgs("lib-1"), { libraryId: "lib-1" });
  assert.deepEqual(buildCoreStopArgs(), {});
  assert.deepEqual(buildCoreStatusArgs("lib-1", "/run/s"), { libraryId: "lib-1", runtimeDir: "/run/s" });
});

test("Core process lifecycle is only available through the desktop transport", () => {
  assert.equal(lifecycleTransportError("tauri"), null);
  const devBridge = lifecycleTransportError("dev-bridge");
  assert.equal(devBridge?.code, "internal");
  assert.equal(devBridge?.details.reason, "lifecycle_unavailable");
  const none = lifecycleTransportError("none");
  assert.equal(none?.code, "internal");
  assert.equal(none?.details.reason, "no_transport");
});

test("lifecycle commands reject clearly without the Tauri transport", async () => {
  const expected = (error: unknown) => normalizeError(error).details.reason === "no_transport";
  await assert.rejects(() => coreStart("/srv/shiori/library"), expected);
  await assert.rejects(() => coreStop(), expected);
  await assert.rejects(() => coreRestart("/srv/shiori/library"), expected);
});

test("desktop-only invoke reports desktop_unavailable outside the Tauri shell", async () => {
  assert.equal(desktopTransportAvailable("tauri"), true);
  assert.equal(desktopTransportAvailable("dev-bridge"), false);
  assert.equal(desktopTransportAvailable("none"), false);
  await assert.rejects(
    () => desktopInvoke("desktop_info"),
    (error: unknown) => {
      const apiError = normalizeError(error);
      return apiError.code === "internal" && apiError.details.reason === "desktop_unavailable";
    },
  );
});
