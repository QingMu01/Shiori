<script setup lang="ts">
import { computed, onMounted, watch, type Component } from "vue";

import Badge from "./components/Badge.vue";
import ErrorNotice from "./components/ErrorNotice.vue";
import ToastStack from "./components/ToastStack.vue";
import ConnectionGate from "./components/ConnectionGate.vue";
import AppNav from "./components/AppNav.vue";
import StatusView from "./views/StatusView.vue";
import SessionsView from "./views/SessionsView.vue";
import ApprovalsView from "./views/ApprovalsView.vue";
import ActivityView from "./views/ActivityView.vue";
import JobsView from "./views/JobsView.vue";
import ImportView from "./views/ImportView.vue";
import OrganizeView from "./views/OrganizeView.vue";
import CollectionsView from "./views/CollectionsView.vue";
import AnalysisView from "./views/AnalysisView.vue";
import AdminSettingsView from "./views/AdminSettingsView.vue";
import { connect, connection, disconnect } from "./stores/connection.ts";
import { latestEventSeq, startEvents, stopEvents } from "./stores/events.ts";
import { loadCollections } from "./stores/collections.ts";
import { VIEWS, navigation, type ViewId } from "./stores/navigation.ts";

const VIEW_COMPONENTS: Record<ViewId, Component> = {
  status: StatusView,
  sessions: SessionsView,
  approvals: ApprovalsView,
  activity: ActivityView,
  jobs: JobsView,
  import: ImportView,
  organize: OrganizeView,
  collections: CollectionsView,
  analysis: AnalysisView,
  settings: AdminSettingsView,
};

const currentView = computed(() => VIEW_COMPONENTS[navigation.active]);
const activeDefinition = computed(() => VIEWS.find((view) => view.id === navigation.active));

const STATUS = {
  connected: { text: "已连接", tone: "success" as const },
  connecting: { text: "连接中", tone: "ghost" as const },
  degraded: { text: "连接已中断", tone: "error" as const },
  idle: { text: "未连接", tone: "neutral" as const },
};
const status = computed(() => STATUS[connection.status]);

// The default runtime directory is resolved by the bridge exactly like the CLI.
onMounted(() => {
  void connect();
});

watch(
  () => connection.status,
  async (value) => {
    if (value !== "connected") {
      stopEvents();
      return;
    }
    const epoch = connection.epoch;
    let fromSeq = connection.server?.server.event_seq;
    if (fromSeq === undefined) {
      try {
        fromSeq = await latestEventSeq();
      } catch {
        fromSeq = 0;
      }
    }
    if (epoch !== connection.epoch || connection.status !== "connected") return;
    startEvents(fromSeq);
    void loadCollections(true);
  },
);

async function reconnect(): Promise<void> {
  await connect(connection.runtimeDir);
}

async function disconnectAll(): Promise<void> {
  await disconnect();
}
</script>

<template>
  <div class="flex h-screen w-screen overflow-hidden bg-base-200 text-base-content">
    <ConnectionGate v-if="!connection.server" />
    <template v-else>
      <AppNav />
      <main class="flex min-w-0 flex-1 flex-col">
        <header class="flex items-center gap-3 border-b border-base-300 bg-base-100 px-4 py-2">
          <h1 class="shrink-0 whitespace-nowrap text-base font-semibold">{{ activeDefinition?.label }}</h1>
          <span class="hidden min-w-0 flex-1 truncate text-xs text-base-content/60 sm:inline" :title="activeDefinition?.hint">{{ activeDefinition?.hint }}</span>
          <div class="ml-auto flex shrink-0 items-center gap-2 text-xs">
            <Badge :text="status.text" :tone="status.tone" />
            <button v-if="connection.status === 'degraded'" type="button" class="btn btn-warning btn-xs" @click="reconnect">
              重新连接
            </button>
            <button type="button" class="btn btn-ghost btn-xs" @click="disconnectAll">断开</button>
          </div>
        </header>
        <div v-if="connection.status === 'degraded' && connection.error" class="px-4 pt-3">
          <ErrorNotice :error="connection.error" title="与 Core 的连接已中断，界面保留当前状态" />
        </div>
        <div class="min-h-0 flex-1 overflow-auto p-4">
          <KeepAlive>
            <component :is="currentView" :key="navigation.active" />
          </KeepAlive>
        </div>
      </main>
    </template>
    <ToastStack />
  </div>
</template>
