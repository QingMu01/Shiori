<script setup lang="ts">
import { computed } from "vue";

import { VIEWS, navigation } from "../stores/navigation.ts";
import { connection } from "../stores/connection.ts";

const current = computed(() => VIEWS.find((view) => view.id === navigation.active));
const libraryId = computed(() => connection.server?.server.library_id ?? "");
const runtimeDir = computed(() => connection.runtimeDir);
</script>

<template>
  <aside class="flex w-56 shrink-0 flex-col border-r border-base-300 bg-base-100">
    <div class="flex items-center gap-2 px-4 py-3">
      <img src="../../src-tauri/icons/32x32.png" width="24" height="24" alt="" />
      <span class="font-semibold">Shiori</span>
    </div>
    <nav class="flex-1 overflow-auto px-2">
      <ul class="menu w-full gap-0.5 p-0 text-sm">
        <li v-for="view in VIEWS" :key="view.id">
          <button type="button" class="justify-start" :class="{ 'menu-active': view.id === navigation.active }" :title="view.hint" @click="navigation.active = view.id">
            {{ view.label }}
          </button>
        </li>
      </ul>
    </nav>
    <div class="border-t border-base-300 px-4 py-3 text-xs text-base-content/60">
      <div class="truncate" :title="runtimeDir">运行时目录：{{ runtimeDir }}</div>
      <div class="truncate font-mono" :title="libraryId">库：{{ libraryId }}</div>
      <div class="mt-1 truncate text-base-content/40" :title="current?.hint">{{ current?.hint }}</div>
    </div>
  </aside>
</template>
