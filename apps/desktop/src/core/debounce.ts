/** Coalesces bursts of triggers (e.g. event generations) into one delayed call. */

export interface DebouncedTask {
  schedule: () => void;
  cancel: () => void;
  pending: () => boolean;
}

export function createDebounced(task: () => void, delayMs: number): DebouncedTask {
  let timer: ReturnType<typeof setTimeout> | null = null;
  return {
    schedule() {
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        task();
      }, delayMs);
    },
    cancel() {
      if (timer === null) return;
      clearTimeout(timer);
      timer = null;
    },
    pending() {
      return timer !== null;
    },
  };
}
