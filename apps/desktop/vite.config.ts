import { defineConfig, type Plugin } from "vite";
import vue from "@vitejs/plugin-vue";
import tailwindcss from "@tailwindcss/vite";
// @ts-expect-error type error without @types/node package
import process from "node:process";
// @ts-expect-error type error without @types/node package
import net from "node:net";
// @ts-expect-error type error without @types/node package
import { readFileSync } from "node:fs";
// @ts-expect-error type error without @types/node package
import path from "node:path";
import { CORE_METHODS } from "./src/core/methods.ts";

const host = process.env.TAURI_DEV_HOST;
const devBridgeEnabled = process.env.SHIORI_DEV_BRIDGE === "1";

const MAX_REQUEST_BYTES = 4 * 1024 * 1024;
const MAX_RESPONSE_BYTES = 64 * 1024 * 1024;

function failure(id, code, message, reason, details = {}) {
  return {
    protocol_version: "1",
    id,
    ok: false,
    error: { code, message, retryable: false, details: { reason, ...details } },
  };
}

/** One NDJSON request/response exchange on the admin socket (contract §2.1). */
function callCore(runtimeDir, request) {
  return new Promise((resolve, reject) => {
    const socket = net.createConnection(path.join(runtimeDir, "admin.sock"));
    const chunks = [];
    let settled = false;
    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      socket.destroy();
      if (error) reject(error);
      else resolve(value);
    };
    socket.setTimeout(60_000, () => finish(new Error("Core did not answer within 60 s")));
    socket.on("error", finish);
    socket.on("end", () => finish(new Error("Core closed the connection before responding")));
    socket.on("connect", () => socket.write(`${JSON.stringify(request)}\n`));
    socket.on("data", (chunk) => {
      chunks.push(chunk);
      const text = Buffer.concat(chunks).toString("utf8");
      const newline = text.indexOf("\n");
      if (newline === -1) {
        if (text.length > MAX_RESPONSE_BYTES) finish(new Error("response frame exceeds 64 MiB"));
        return;
      }
      try {
        finish(undefined, JSON.parse(text.slice(0, newline)));
      } catch (error) {
        finish(error instanceof Error ? error : new Error(String(error)));
      }
    });
  });
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    req.on("data", (chunk) => {
      size += chunk.length;
      if (size > MAX_REQUEST_BYTES) {
        reject(new Error("request body exceeds 4 MiB"));
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
    req.on("error", reject);
  });
}

/**
 * Development-only relay to a running Core, so the window can be exercised in
 * a plain browser with `SHIORI_DEV_BRIDGE=1 SHIORI_RUNTIME_DIR=<dir> pnpm dev`.
 * It forwards `POST /__core {method, params, idempotency_key?}` over the same
 * NDJSON admin channel the Rust bridge uses and returns Core's response line
 * untouched. It shares the whitelist with the Rust bridge, is never part of the
 * Tauri build, and only works where Core exposes a Unix socket (Linux/macOS).
 */
function shioriDevBridge(): Plugin {
  let counter = 0;
  return {
    name: "shiori-dev-core-bridge",
    apply: "serve",
    configureServer(server) {
      server.middlewares.use("/__core", (req, res) => {
        const id = `dev-bridge-${++counter}`;
        const send = (status, body) => {
          res.statusCode = status;
          res.setHeader("Content-Type", "application/json");
          res.end(JSON.stringify(body));
        };
        const runtimeDir = process.env.SHIORI_RUNTIME_DIR;
        if (!runtimeDir) {
          send(500, failure(id, "internal", "SHIORI_RUNTIME_DIR is not set for the dev bridge", "bridge_unavailable"));
          return;
        }
        if (req.method !== "POST") {
          send(405, failure(id, "invalid_request", "the dev bridge only accepts POST", "method_not_allowed"));
          return;
        }
        readBody(req)
          .then(
            (text) => JSON.parse(text) as { method?: unknown; params?: unknown; idempotency_key?: unknown },
            () => null,
          )
          .then((body) => {
            if (typeof body !== "object" || body === null) {
              send(400, failure(id, "invalid_request", "request body must be a JSON object", "invalid_json"));
              return null;
            }
            const method = body.method;
            if (typeof method !== "string" || !(CORE_METHODS as readonly string[]).includes(method)) {
              send(
                403,
                failure(id, "invalid_request", "method is not available from the desktop window", "method_not_allowed", {
                  field: "method",
                  method: String(method),
                }),
              );
              return null;
            }
            const params = body.params ?? {};
            if (typeof params !== "object" || params === null || Array.isArray(params)) {
              send(400, failure(id, "invalid_request", "params must be an object", "invalid_type", { field: "params" }));
              return null;
            }
            const token = readFileSync(path.join(runtimeDir, "admin.token"), "utf8").trim();
            const request = {
              protocol_version: "1",
              id,
              method,
              params,
              token,
              ...(typeof body.idempotency_key === "string" ? { idempotency_key: body.idempotency_key } : {}),
            };
            return callCore(runtimeDir, request).then((frame) => send(200, frame));
          })
          .catch((error) => {
            const message = error instanceof Error ? error.message : String(error);
            // A missing socket (ENOENT) just means no Core is running there.
            send(502, failure(id, "internal", `transport error: ${message}`, "transport_error"));
          });
      });
    },
  };
}

// https://vite.dev/config/
export default defineConfig(({ command }) => ({
  plugins: [vue(), tailwindcss(), ...(devBridgeEnabled ? [shioriDevBridge()] : [])],

  // Read by src/core/transport.ts; `false` outside the dev server so the dev
  // branch is dropped from production builds.
  define: { __SHIORI_DEV_BRIDGE__: JSON.stringify(devBridgeEnabled && command === "serve") },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
