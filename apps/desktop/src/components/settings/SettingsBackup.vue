<script setup lang="ts">
import { ref } from "vue";

import Badge from "../../components/Badge.vue";
import ConfirmDialog from "../../components/ConfirmDialog.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import JsonDetails from "../../components/JsonDetails.vue";
import { api } from "../../core/api.ts";
import { formatBytes, formatTime, shortId } from "../../core/format.ts";
import { BACKUP_ISSUE_LABELS, label } from "../../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type {
  ApiError,
  BackupInfo,
  BackupRestoreParams,
  BackupVerifyResult,
  RestoreResult,
} from "../../core/types.ts";
import { notify, notifyError } from "../../stores/notice.ts";

// --- create -----------------------------------------------------------------

const destination = ref("");
const creating = ref(false);
const createError = ref<ApiError | null>(null);
const created = ref<BackupInfo | null>(null);

async function createBackup(): Promise<void> {
  const path = destination.value.trim();
  if (!path) {
    notify({ kind: "warning", title: "请填写备份目标绝对路径" });
    return;
  }
  creating.value = true;
  createError.value = null;
  created.value = null;
  try {
    const result = await api.adminBackupCreate({ destination: path }, newIdempotencyKey("admin.backup.create"));
    created.value = result;
    verifyPath.value = result.path;
    backupPath.value = result.path;
    notify({ kind: "success", title: `备份已创建：${shortId(result.backup_id)}` });
  } catch (caught) {
    createError.value = normalizeError(caught);
  } finally {
    creating.value = false;
  }
}

// --- verify -----------------------------------------------------------------

const verifyPath = ref("");
const verifying = ref(false);
const verifyError = ref<ApiError | null>(null);
const verified = ref<BackupVerifyResult | null>(null);

async function verifyBackup(): Promise<void> {
  const path = verifyPath.value.trim();
  if (!path) {
    notify({ kind: "warning", title: "请填写要校验的备份目录" });
    return;
  }
  verifying.value = true;
  verifyError.value = null;
  verified.value = null;
  try {
    const result = await api.adminBackupVerify({ path });
    verified.value = result;
    notify({
      kind: result.valid ? "success" : "warning",
      title: result.valid ? "备份校验通过" : `备份校验发现 ${result.issues.length} 个问题`,
    });
  } catch (caught) {
    verifyError.value = normalizeError(caught);
  } finally {
    verifying.value = false;
  }
}

// --- restore ----------------------------------------------------------------

const backupPath = ref("");
const targetPath = ref("");
const expectedSnapshot = ref("");
const restoring = ref(false);
const restoreError = ref<ApiError | null>(null);
const restored = ref<RestoreResult | null>(null);
const confirmRestoreOpen = ref(false);

function requestRestore(): void {
  const from = backupPath.value.trim();
  const target = targetPath.value.trim();
  if (!from || !target) {
    notify({ kind: "warning", title: "请填写备份目录与恢复目标路径" });
    return;
  }
  confirmRestoreOpen.value = true;
}

async function restoreConfirmed(): Promise<void> {
  confirmRestoreOpen.value = false;
  const from = backupPath.value.trim();
  const target = targetPath.value.trim();
  restoring.value = true;
  restoreError.value = null;
  restored.value = null;
  const params: BackupRestoreParams = { backup_path: from, target_path: target };
  const expected = expectedSnapshot.value.trim();
  if (expected) params.expected_snapshot_sha256 = expected;
  try {
    const result = await api.adminBackupRestore(params, newIdempotencyKey("admin.backup.restore"));
    restored.value = result;
    notify({ kind: "success", title: "恢复完成：已生成新的目标库目录" });
  } catch (caught) {
    restoreError.value = normalizeError(caught);
    notifyError("从备份恢复失败", caught);
  } finally {
    restoring.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-2">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">创建备份</h2>
        <div class="text-xs text-base-content/60">
          备份目录自包含 <code class="rounded bg-base-200 px-1">backup.json</code>、一致 SQLite 快照
          <code class="rounded bg-base-200 px-1">catalog.db</code>、<code class="rounded bg-base-200 px-1">library.json</code>
          与未清除资产引用的全部 Blob；不包含派生层、临时文件、旧备份、会话密钥或提供方秘密。目标必须是全新不存在的绝对路径，父目录存在可写，且不能与库目录或运行时目录重叠。
        </div>
        <form class="flex flex-wrap items-end gap-2 text-sm" @submit.prevent="createBackup">
          <label class="form-control min-w-0 flex-1 sm:min-w-64">
            <span class="mb-1 text-xs text-base-content/60">目标绝对路径（必须尚不存在）</span>
            <input v-model="destination" class="input input-sm w-full font-mono" placeholder="/home/user/shiori-backups/backup-1" />
          </label>
          <button type="submit" class="btn btn-primary btn-sm" :disabled="creating">
            <span v-if="creating" class="loading loading-spinner loading-xs"></span>
            创建备份
          </button>
        </form>
        <ErrorNotice v-if="createError" :error="createError" title="创建备份失败" />
        <div v-if="created" class="flex flex-col gap-2 rounded bg-base-200 p-3 text-xs">
          <div class="flex flex-wrap items-center gap-2">
            <Badge text="备份完成" tone="success" />
            <span class="font-mono">{{ created.backup_id }}</span>
            <span>schema {{ created.library_schema_version }}</span>
          </div>
          <div class="grid grid-cols-2 gap-x-4 gap-y-1">
            <span class="text-base-content/60">路径</span><span class="break-all font-mono">{{ created.path }}</span>
            <span class="text-base-content/60">创建时间</span><span>{{ formatTime(created.created_at) }}</span>
            <span class="text-base-content/60">库 ID</span><span class="break-all font-mono">{{ created.library_id }}</span>
            <span class="text-base-content/60">Blob 数 / 字节</span><span>{{ created.blob_count }} / {{ formatBytes(created.blob_bytes) }}</span>
            <span class="text-base-content/60">快照摘要</span><span class="break-all font-mono">{{ created.snapshot_sha256 }}</span>
          </div>
          <JsonDetails :value="created" label="查看 BackupInfo JSON" />
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">校验备份</h2>
        <div class="text-xs text-base-content/60">
          只读校验清单规范字节、catalog/library 摘要、Blob 列表与哈希、SQLite 完整性与引用一致性，不写审计也不修改备份。
        </div>
        <form class="flex flex-wrap items-end gap-2 text-sm" @submit.prevent="verifyBackup">
          <label class="form-control min-w-0 flex-1 sm:min-w-64">
            <span class="mb-1 text-xs text-base-content/60">备份目录绝对路径</span>
            <input v-model="verifyPath" class="input input-sm w-full font-mono" placeholder="/home/user/shiori-backups/backup-1" />
          </label>
          <button type="submit" class="btn btn-sm" :disabled="verifying">
            <span v-if="verifying" class="loading loading-spinner loading-xs"></span>
            校验
          </button>
        </form>
        <ErrorNotice v-if="verifyError" :error="verifyError" title="校验备份失败" />
        <div v-if="verified" class="flex flex-col gap-2 rounded bg-base-200 p-3 text-xs">
          <div class="flex flex-wrap items-center gap-2">
            <Badge :text="verified.valid ? '校验通过' : '校验未通过'" :tone="verified.valid ? 'success' : 'error'" />
            <span v-if="verified.backup_id" class="font-mono">{{ verified.backup_id }}</span>
            <span v-if="verified.library_schema_version !== undefined">schema {{ verified.library_schema_version }}</span>
            <span v-if="verified.blob_count !== undefined">Blob {{ verified.blob_count }}</span>
          </div>
          <div v-if="verified.snapshot_sha256" class="break-all font-mono text-base-content/70">snapshot {{ verified.snapshot_sha256 }}</div>
          <div v-if="verified.library_id" class="break-all font-mono text-base-content/70">library {{ verified.library_id }}</div>
          <div v-if="verified.issues.length > 0" class="overflow-x-auto">
            <table class="table table-xs">
              <thead>
                <tr><th>问题码</th><th>说明</th><th>详情</th></tr>
              </thead>
              <tbody>
                <tr v-for="(issue, index) in verified.issues" :key="`${issue.code}:${index}`">
                  <td class="font-mono">{{ issue.code }}</td>
                  <td>{{ label(BACKUP_ISSUE_LABELS, issue.code) }}</td>
                  <td class="font-mono text-base-content/70">{{ issue.detail ?? "—" }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <div v-else class="text-success">没有发现问题。</div>
          <JsonDetails :value="verified" label="查看 BackupVerifyResult JSON" />
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm xl:col-span-2">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">从备份恢复到新库路径</h2>
        <div class="alert alert-warning alert-soft text-xs">
          <div>
            恢复在运行中的 Core 上把备份恢复到<strong>全新目标路径</strong>，<strong>不会替换当前服务的库，也不会自动切换</strong>。恢复完成后仍需使用新的库路径重启 Core 才会生效；
            旧会话会全部撤销（需重新打开自动会话或重新签发），派生索引/预览会清空并需要重建。目标路径必须尚不存在，且不能与当前库目录、运行时目录或备份目录重叠。
          </div>
        </div>
        <form class="grid gap-3 text-sm sm:grid-cols-2 lg:grid-cols-3" @submit.prevent="requestRestore">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">备份目录 backup_path</span>
            <input v-model="backupPath" class="input input-sm font-mono" placeholder="/home/user/shiori-backups/backup-1" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">恢复目标 target_path（全新不存在）</span>
            <input v-model="targetPath" class="input input-sm font-mono" placeholder="/home/user/Shiori/library-restored" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">期望快照摘要 expected_snapshot_sha256 （可选）</span>
            <input v-model="expectedSnapshot" class="input input-sm font-mono" placeholder="sha256 hex" />
          </label>
          <div class="sm:col-span-2 lg:col-span-3">
            <button type="submit" class="btn btn-error btn-sm" :disabled="restoring">
              <span v-if="restoring" class="loading loading-spinner loading-xs"></span>
              从备份恢复…
            </button>
          </div>
        </form>
        <ErrorNotice v-if="restoreError" :error="restoreError" title="从备份恢复失败" />
        <div v-if="restored" class="flex flex-col gap-2 rounded bg-base-200 p-3 text-xs">
          <div class="flex flex-wrap items-center gap-2">
            <Badge text="恢复完成" tone="success" />
            <span class="font-mono">{{ restored.library_id }}</span>
            <span>schema {{ restored.library_schema_version }}</span>
            <Badge v-if="restored.requires_session_reissue" text="需要重新打开/签发会话" tone="warning" />
            <Badge v-if="restored.rebuild_required" text="需要重建派生索引" tone="warning" />
          </div>
          <div class="grid grid-cols-2 gap-x-4 gap-y-1">
            <span class="text-base-content/60">新库路径</span><span class="break-all font-mono">{{ restored.library_path }}</span>
            <span class="text-base-content/60">备份 ID</span><span class="break-all font-mono">{{ restored.backup_id }}</span>
            <span class="text-base-content/60">快照摘要</span><span class="break-all font-mono">{{ restored.snapshot_sha256 }}</span>
            <span class="text-base-content/60">已校验 Blob</span><span>{{ restored.blobs_verified }}</span>
            <span class="text-base-content/60">已撤销会话</span><span>{{ restored.sessions_revoked }}</span>
            <span class="text-base-content/60">派生数据已清空</span><span>{{ restored.derived_cleared ? "是" : "否" }}</span>
          </div>
          <div v-if="restored.warnings.length > 0" class="flex flex-col gap-1">
            <div class="font-medium text-warning">警告</div>
            <ul class="list-disc pl-5">
              <li v-for="(warning, index) in restored.warnings" :key="index">{{ warning }}</li>
            </ul>
          </div>
          <div class="alert alert-info alert-soft">
            当前 Core 仍运行在原库上。请停止当前 Core 后，以 <code class="rounded bg-base-100 px-1">--library {{ restored.library_path }}</code> 启动 Core 使用恢复后的库；自动会话会重新打开，显式令牌需重新签发。
          </div>
          <JsonDetails :value="restored" label="查看 RestoreResult JSON" />
        </div>
      </div>
    </section>

    <ConfirmDialog
      :open="confirmRestoreOpen"
      title="从备份恢复到新库"
      :message="`将校验并把备份 ${backupPath} 恢复到全新目标路径 ${targetPath}。\n\n恢复不会替换当前运行 Core 的库，也不会自动切换；新库中旧会话全部撤销、派生数据清空并需要重建。确定继续吗？`"
      confirm-label="恢复"
      danger
      :busy="restoring"
      @confirm="restoreConfirmed"
      @cancel="confirmRestoreOpen = false"
    />
  </div>
</template>
