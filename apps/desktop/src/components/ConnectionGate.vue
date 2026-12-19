<script setup lang="ts">
import { computed, ref } from "vue";

import ErrorNotice from "./ErrorNotice.vue";
import { RUNTIME_DIR_RULES, connect, connection } from "../stores/connection.ts";

const runtimeDir = ref("");
const busy = ref(false);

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

const rules = RUNTIME_DIR_RULES;

async function submit(): Promise<void> {
  busy.value = true;
  try {
    await connect(runtimeDir.value.trim() || undefined);
  } finally {
    busy.value = false;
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

        <div class="alert alert-info alert-soft text-sm">
          <div>
            <div class="font-medium">如何让 Core 运行起来</div>
            <ol class="mt-1 list-decimal space-y-1 pl-5">
              <li>
                启动 Core（运行时目录默认按下面的规则解析，也可用
                <code class="rounded bg-base-200 px-1">--runtime-dir</code> 指定）：
                <div class="mockup-code mt-1 text-xs">
                  <pre data-prefix="$"><code>shiori core start --library &lt;库目录&gt;</code></pre>
                  <pre data-prefix="$"><code>shiori core status</code></pre>
                </div>
              </li>
              <li>Core 启动后会在运行时目录写入 <code class="rounded bg-base-200 px-1">admin.token</code> 与管理通道端点。</li>
              <li>回到这里点击“连接”；也可以手动指定运行时目录。</li>
            </ol>
          </div>
        </div>

        <div class="text-sm">
          <div class="font-medium">运行时目录解析顺序（与 CLI 相同）</div>
          <ol class="mt-1 list-decimal pl-5 text-base-content/70">
            <li v-for="rule in rules" :key="rule">{{ rule }}</li>
          </ol>
        </div>

        <ErrorNotice v-if="connection.error" :error="connection.error" title="连接失败" />

        <form class="flex items-end gap-2" @submit.prevent="submit">
          <label class="form-control flex-1">
            <span class="mb-1 text-xs text-base-content/60">运行时目录（留空则按默认规则解析）</span>
            <input v-model="runtimeDir" class="input input-sm w-full font-mono" placeholder="/run/user/1000/shiori" />
          </label>
          <button type="submit" class="btn btn-primary btn-sm" :disabled="busy || connection.status === 'connecting'">
            <span v-if="busy || connection.status === 'connecting'" class="loading loading-spinner loading-xs"></span>
            连接
          </button>
        </form>
      </div>
    </section>
  </main>
</template>
