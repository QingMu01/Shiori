/**
 * Tiny registry for work that must finish or be explicitly aborted before the
 * active library/workspace context switches (for example a pending upload).
 * The import wizard registers one guard; the shell asks before switching.
 */

export interface LibrarySwitchGuard {
  /** Human-readable reason when switching must wait/confirm, else null. */
  reason: () => string | null;
  /** Cancels/aborts the guarded work so switching can proceed. */
  abort: () => void;
}

let activeGuard: LibrarySwitchGuard | null = null;

export function registerLibrarySwitchGuard(guard: LibrarySwitchGuard): () => void {
  activeGuard = guard;
  return () => {
    if (activeGuard === guard) activeGuard = null;
  };
}

export function librarySwitchBlockReason(): string | null {
  return activeGuard?.reason() ?? null;
}

export function abortBlockingLibraryWork(): boolean {
  if (!activeGuard) return false;
  const blocked = activeGuard.reason() !== null;
  if (blocked) activeGuard.abort();
  return blocked;
}
