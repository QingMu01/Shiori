<script setup lang="ts">
import { computed, ref } from "vue";

import ErrorNotice from "./ErrorNotice.vue";
import { validateCoreStartInput, type CoreStartInput } from "../core/lifecycle.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError } from "../core/types.ts";
import { RUNTIME_DIR_RULES, connect, connection, startCore } from "../stores/connection.ts";

const failedDetails = connection.error?.details ?? {};
const failedLibrary = typeof failedDetails.library_dir === "string" ? failedDetails.library_dir : "";
const failedRuntime = typeof failedDetails.runtime_dir === "string" ? failedDetails.runtime_dir : "";
const connectRuntimeDir = ref(failedRuntime || connection.runtimeDir);
const startRuntimeDir = ref(failedRuntime || connection.runtimeDir);
const libraryDir = ref(failedLibrary);
const busy = ref(false);
const starting = ref(false);
const startError = ref<ApiError | null>(null);

const transportText = computed(() => {
  switch (connection.transport) {
    case "tauri":
      return "桌面环境（通过 Rust 桥接连接 Core 管理通道）";
    case "dev-bridge":
      return "浏览器联调（经开发桥连接 Core 管理通道）";
    default:
      return "当前不在桌面环境中，也没有启用开发联调桥";
  }
});

const canManageCore = computed(() => connection.transport === "tauri");
const rules = RUNTIME_DIR_RULES;

async function submitConnect(): Promise<void> {
  busy.value = true;
  startError.value = null;
  try {
    await connect(connectRuntimeDir.value.trim() || undefined);
  } finally {
    busy.value = false;
  }
}

async function submitStart(): Promise<void> {
  startError.value = null;
  let input: CoreStartInput;
  try {
    input = validateCoreStartInput(libraryDir.value, startRuntimeDir.value);
  } catch (error) {
    startError.value = normalizeError(error);
    return;
  }
  starting.value = true;
  try {
    await startCore(input.libraryDir, input.runtimeDir);
  } catch (error) {
    startError.value = normalizeError(error);
  } finally {
    starting.value = false;
  }
}
</script>

<template>
  <main class="grid h-full w-full place-items-center overflow-auto bg-base-200 p-6">
    <section class="card w-full max-w-2xl bg-base-100 shadow-sm">
      <div class="card-body gap-4">
        <div class="flex items-center gap-3">
          <img src="../../src-tauri/icons/128x128.png" width="48" height="48" alt="" />
          <div>
            <h1 class="text-xl font-semibold">Shiori 监督界面</h1>
            <p class="text-sm text-base-content/60">尚未连接到 Core。桌面端只通过 Core API 访问资产库。</p>
          </div>
        </div>

        <p class="text-sm">
          运行方式：<span class="font-medium">{{ transportText }}</span>
        </p>
        <p v-if="connection.transport === 'none'" class="text-sm text-base-content/70">
          请通过 <code class="rounded bg-base-200 px-1">pnpm tauri dev</code> 启动桌面应用；若要在浏览器中联调，请以
          <code class="rounded bg-base-200 px-1">SHIORI_DEV_BRIDGE=1 pnpm dev</code> 启动开发服务器。
        </p>

        <div class="rounded-box border border-base-300 bg-base-200/40 p-3">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <h2 class="text-sm font-semibold">启动 Core</h2>
            <span class="text-xs text-base-content/60">独立进程 · 不内嵌 Core</span>
          </div>
          <p class="mt-1 text-xs text-base-content/60">
            桌面应用可直接启动同目录的独立 <code class="rounded bg-base-200 px-1">shiori-core</code>
            进程；窗口仍只通过 Core API 访问资产库，不直接访问数据库、Blob 或索引。
          </p>

          <form v-if="canManageCore" class="mt-3 flex flex-col gap-2" @submit.prevent="submitStart">
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">库目录（必填，绝对路径）</span>
              <input
                v-model="libraryDir"
                class="input input-sm w-full font-mono"
                placeholder="/home/user/Shiori/library"
              />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">运行时目录（可选，留空则按下方规则解析）</span>
              <input
                v-model="startRuntimeDir"
                class="input input-sm w-full font-mono"
                placeholder="/run/user/1000/shiori"
              />
            </label>
            <div class="flex flex-wrap items-center gap-2">
              <button
                type="submit"
                class="btn btn-primary btn-sm"
                :disabled="starting || busy || connection.status === 'connecting'"
              >
                <span v-if="starting" class="loading loading-spinner loading-xs"></span>
                {{ starting ? "正在启动…" : "启动 Core" }}
              </button>
              <span class="text-xs text-base-content/60">成功后自动连接；日志写入运行时目录的 core.log。</span>
            </div>
          </form>
          <p v-else class="mt-2 text-xs text-base-content/70">
            当前运行方式不能从窗口启动或停止 Core；请在终端使用下方 CLI 命令，或使用桌面应用。
          </p>
          <div v-if="startError" class="mt-2">
            <ErrorNotice :error="startError" title="启动 Core 失败" />
          </div>
        </div>

        <div class="alert alert-info alert-soft text-sm">
          <div>
            <div class="font-medium">也可以从终端启动 Core</div>
            <ol class="mt-1 list-decimal space-y-1 pl-5">
              <li>
                运行时目录默认按下面的规则解析，也可用
                <code class="rounded bg-base-200 px-1">--runtime-dir</code> 指定：
                <div class="mockup-code mt-1 text-xs">
                  <pre data-prefix="$"><code>shiori core start --library &lt;库目录&gt;</code></pre>
                  <pre data-prefix="$"><code>shiori core status</code></pre>
                </div>
              </li>
              <li>Core 启动后会在运行时目录写入 <code class="rounded bg-base-200 px-1">admin.token</code> 与管理通道端点。</li>
              <li>桌面启动会自动连接；从终端启动后回到这里点击“连接”，也可以手动指定运行时目录。</li>
            </ol>
          </div>
        </div>

        <div class="text-sm">
          <div class="font-medium">运行时目录解析顺序（与 CLI 相同）</div>
          <ol class="mt-1 list-decimal pl-5 text-base-content/70">
            <li v-for="rule in rules" :key="rule">{{ rule }}</li>
          </ol>
        </div>

        <div class="divider my-0 text-xs">连接到已运行的 Core</div>

        <ErrorNotice v-if="connection.error" :error="connection.error" title="连接或启动 Core 失败" />

        <form class="flex items-end gap-2" @submit.prevent="submitConnect">
          <label class="form-control flex-1">
            <span class="mb-1 text-xs text-base-content/60">运行时目录（留空则按默认规则解析）</span>
            <input v-model="connectRuntimeDir" class="input input-sm w-full font-mono" placeholder="/run/user/1000/shiori" />
          </label>
          <button
            type="submit"
            class="btn btn-primary btn-sm"
            :disabled="busy || starting || connection.status === 'connecting'"
          >
            <span v-if="busy || connection.status === 'connecting'" class="loading loading-spinner loading-xs"></span>
            连接
          </button>
        </form>
      </div>
    </section>
  </main>
</template>
