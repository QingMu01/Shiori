/** Transient toast notifications; errors keep their ApiError for details. */

import { reactive } from "vue";

import { describeError } from "../core/labels.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError } from "../core/types/index.ts";

export type NoticeKind = "info" | "success" | "warning" | "error";

export interface Notice {
  id: number;
  kind: NoticeKind;
  title: string;
  detail?: string;
  nextStep?: string;
  error?: ApiError;
}

export const notices = reactive<{ items: Notice[] }>({ items: [] });

let nextId = 1;

export function notify(
  notice: Omit<Notice, "id">,
  options: { timeoutMs?: number } = {},
): void {
  const item: Notice = { id: nextId++, ...notice };
  notices.items.push(item);
  const timeoutMs = options.timeoutMs ?? (notice.kind === "error" ? 0 : 6000);
  if (timeoutMs > 0) {
    setTimeout(() => dismissNotice(item.id), timeoutMs);
  }
}

/** Report a failed call with the human explanation and the raw error attached. */
export function notifyError(title: string, error: unknown): void {
  const apiError = normalizeError(error);
  const described = describeError(apiError);
  notify({
    kind: apiError.code === "internal" ? "error" : "warning",
    title: `${title}：${described.title}`,
    nextStep: described.nextStep,
    error: apiError,
  });
}

export function dismissNotice(id: number): void {
  const index = notices.items.findIndex((item) => item.id === id);
  if (index >= 0) notices.items.splice(index, 1);
}
