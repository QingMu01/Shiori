/**
 * Methods the desktop bridge relays to Core. This list must stay identical, in
 * order, to `ALLOWED_METHODS` in `src-tauri/src/lib.rs` and to the dev bridge
 * in `vite.config.ts`; `methods.test.ts` compares them.
 */
export const CORE_METHODS = [
  "server.info",
  "session.info",
  "events.read",
  "assets.get",
  "assets.search",
  "facets.list",
  "previews.get",
  "previews.read",
  "content.read",
  "jobs.get",
  "jobs.list",
  "analysis.coverage",
  "assets.update_metadata",
  "assets.revert_metadata",
  "assets.review_metadata",
  "collections.list",
  "collections.update",
  "admin.server.info",
  "admin.session.issue",
  "admin.session.list",
  "admin.session.refresh",
  "admin.session.set_tier",
  "admin.session.revoke",
  "admin.import_root.list",
  "admin.import_root.add",
  "admin.import_root.remove",
  "admin.analysis.provider.list",
  "admin.analysis.provider.set",
  "admin.analysis.provider.remove",
  "admin.analysis.settings.get",
  "admin.analysis.settings.set",
  "admin.analysis.policy.get",
  "admin.analysis.policy.list",
  "admin.analysis.policy.set",
  "admin.analysis.batch.preview",
  "admin.analysis.batch.submit",
  "admin.analysis.usage",
  "admin.maintenance.gc",
  "admin.maintenance.pause_derived",
  "admin.maintenance.resume_derived",
  "admin.maintenance.pause_index",
  "admin.maintenance.resume_index",
  "admin.field_policy.get",
  "admin.field_policy.list",
  "admin.field_policy.set",
  "admin.tag_promotion.get",
  "admin.tag_promotion.set",
  "admin.tag_promotion.list",
  "admin.tag_promotion.revert",
  "admin.controlled_terms.list",
  "admin.controlled_terms.set",
  "admin.audit.read",
  "assets.import.plan",
  "assets.import.commit",
  "assets.frame_structure.detect",
  "assets.replace_content",
  "assets.set_frame_structure",
  "assets.move",
  "assets.trash",
  "assets.restore",
  "assets.restore_version",
  "admin.retention.get",
  "admin.retention.set",
  "admin.retention.purge",
] as const;

export type CoreMethod = (typeof CORE_METHODS)[number];

const KNOWN: readonly string[] = CORE_METHODS;

export function isCoreMethod(value: string): value is CoreMethod {
  return KNOWN.includes(value);
}
