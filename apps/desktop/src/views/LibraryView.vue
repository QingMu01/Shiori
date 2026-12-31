<script setup lang="ts">
import { computed } from "vue";

import LibraryAssetsTab from "../components/library/LibraryAssetsTab.vue";
import LibraryTrashTab from "../components/library/LibraryTrashTab.vue";
import { connection, libraryDisplayName } from "../stores/connection.ts";
import { LIBRARY_TABS, navigation } from "../stores/navigation.ts";
import CollectionsView from "./CollectionsView.vue";

const activeLibraryLabel = computed(() => {
  const name = connection.activeLibraryName?.trim();
  const alias = connection.activeLibraryAlias?.trim();
  if (name && alias) return `${name}（${alias}）`;
  return name || alias || libraryDisplayName.value;
});
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <div class="flex flex-wrap items-center gap-2 text-xs text-base-content/60">
      <span>当前素材库：<span class="font-medium text-base-content">{{ activeLibraryLabel }}</span></span>
      <span v-if="connection.activeLibraryId" class="font-mono text-[11px]" :title="connection.activeLibraryId">
        {{ connection.activeLibraryId }}
      </span>
      <span v-if="connection.activeLibraryDir" class="truncate font-mono text-[11px]" :title="connection.activeLibraryDir">
        · {{ connection.activeLibraryDir }}
      </span>
    </div>

    <div
      role="tablist"
      aria-label="素材库分区"
      class="flex flex-wrap items-center gap-1.5 self-start rounded-box border border-base-300 bg-base-100 p-1.5 shadow-sm"
    >
      <button
        v-for="tab in LIBRARY_TABS"
        :key="tab.id"
        type="button"
        role="tab"
        class="btn btn-sm h-auto min-h-0 border"
        :class="navigation.libraryTab === tab.id ? 'btn-primary shadow-sm' : 'btn-ghost border-transparent'"
        :aria-selected="navigation.libraryTab === tab.id"
        @click="navigation.libraryTab = tab.id"
      >
        {{ tab.label }}
      </button>
    </div>

    <div role="tabpanel" class="min-w-0">
      <KeepAlive>
        <LibraryAssetsTab v-if="navigation.libraryTab === 'assets'" />
        <LibraryTrashTab v-else-if="navigation.libraryTab === 'trash'" />
        <CollectionsView v-else />
      </KeepAlive>
    </div>
  </div>
</template>
