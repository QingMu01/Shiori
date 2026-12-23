<script setup lang="ts">
import LibraryAssetsTab from "../components/library/LibraryAssetsTab.vue";
import LibraryHubTab from "../components/library/LibraryHubTab.vue";
import LibraryTrashTab from "../components/library/LibraryTrashTab.vue";
import { LIBRARY_TABS, navigation } from "../stores/navigation.ts";
import CollectionsView from "./CollectionsView.vue";
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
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
        <CollectionsView v-else-if="navigation.libraryTab === 'collections'" />
        <LibraryHubTab v-else />
      </KeepAlive>
    </div>
  </div>
</template>
