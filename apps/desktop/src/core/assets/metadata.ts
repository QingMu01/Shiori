/**
 * Pure helpers for the metadata editor: turning an asset's fields into an
 * editable draft and diffing a draft back into a `MetadataPatch`. No validation
 * happens here — Core owns the rules and reports them per item.
 */

import type {
  AssetRelation,
  AssetView,
  DescriptiveField,
  JsonValue,
  MachineSuggestions,
  MetadataFields,
  MetadataPatch,
  WritableRelationKind,
} from "../types/index.ts";

export const SCALAR_FIELDS = ["title", "summary", "description", "category", "series", "notes"] as const;
export type ScalarField = (typeof SCALAR_FIELDS)[number];

export const LIST_FIELDS = ["applicable_scenes", "avoid_scenes"] as const;
export type ListField = (typeof LIST_FIELDS)[number];

export const WRITABLE_RELATION_KINDS: readonly WritableRelationKind[] = [
  "variant_of",
  "alternative_to",
  "references",
];

/** Editable copy of the descriptive fields; lists are one item per line. */
export interface MetadataDraft {
  title: string;
  summary: string;
  description: string;
  category: string;
  series: string;
  notes: string;
  applicable_scenes: string;
  avoid_scenes: string;
  tags: string;
  relations: AssetRelation[];
}

export function draftFromFields(fields: MetadataFields): MetadataDraft {
  return {
    title: fields.title ?? "",
    summary: fields.summary ?? "",
    description: fields.description ?? "",
    category: fields.category ?? "",
    series: fields.series ?? "",
    notes: fields.notes ?? "",
    applicable_scenes: (fields.applicable_scenes ?? []).join("\n"),
    avoid_scenes: (fields.avoid_scenes ?? []).join("\n"),
    tags: (fields.tags ?? []).join("\n"),
    relations: (fields.relations ?? []).map((relation) => ({ ...relation })),
  };
}

export function draftFromAsset(asset: AssetView): MetadataDraft {
  return draftFromFields(asset.metadata.fields);
}

export function splitTags(text: string): string[] {
  return text
    .split(/\r?\n|,/)
    .map((tag) => tag.trim())
    .filter((tag) => tag.length > 0);
}

function splitLines(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}

function sameRelation(a: AssetRelation, b: AssetRelation): boolean {
  return a.kind === b.kind && a.asset_id === b.asset_id;
}

/**
 * Diff `draft` against `current`. Scalars are only sent when changed and
 * non-empty (the contract has no "clear" for them); lists are sent whole;
 * tags and relations become add/remove sets. `derived_from` is written by the
 * save-as command only and is therefore carried over untouched.
 */
export function buildPatch(draft: MetadataDraft, current: MetadataFields): MetadataPatch {
  const patch: MetadataPatch = {};
  const scalars: Record<ScalarField, string> = {
    title: draft.title,
    summary: draft.summary,
    description: draft.description,
    category: draft.category,
    series: draft.series,
    notes: draft.notes,
  };
  for (const key of SCALAR_FIELDS) {
    const value = scalars[key];
    if (value !== "" && value !== (current[key] ?? "")) patch[key] = value;
  }
  const lists: Record<ListField, string> = {
    applicable_scenes: draft.applicable_scenes,
    avoid_scenes: draft.avoid_scenes,
  };
  for (const key of LIST_FIELDS) {
    const value = splitLines(lists[key]);
    if (!sameList(value, current[key] ?? [])) patch[key] = value;
  }

  const currentTags = current.tags ?? [];
  const desiredTags = splitTags(draft.tags);
  const tagsAdd = desiredTags.filter((tag) => !currentTags.includes(tag));
  const tagsRemove = currentTags.filter((tag) => !desiredTags.includes(tag));
  if (tagsAdd.length > 0) patch.tags_add = tagsAdd;
  if (tagsRemove.length > 0) patch.tags_remove = tagsRemove;

  const currentRelations = current.relations ?? [];
  // `derived_from` is written only by the save-as command: keep such relations
  // out of the removal set even though the draft cannot edit them.
  const readOnly = currentRelations.filter((relation) => relation.kind === "derived_from");
  const desiredRelations = [...draft.relations];
  for (const relation of readOnly) {
    if (!desiredRelations.some((item) => sameRelation(item, relation))) desiredRelations.push({ ...relation });
  }
  const relationsAdd = desiredRelations.filter(
    (relation) =>
      WRITABLE_RELATION_KINDS.includes(relation.kind as WritableRelationKind) &&
      !currentRelations.some((item) => sameRelation(item, relation)),
  );
  const relationsRemove = currentRelations.filter((item) => !desiredRelations.some((relation) => sameRelation(relation, item)));
  if (relationsAdd.length > 0) {
    patch.relations_add = relationsAdd.map((relation) => ({
      kind: relation.kind as WritableRelationKind,
      asset_id: relation.asset_id,
    }));
  }
  if (relationsRemove.length > 0) patch.relations_remove = relationsRemove.map((relation) => ({ ...relation }));

  return patch;
}

export function isPatchEmpty(patch: MetadataPatch): boolean {
  return Object.keys(patch).length === 0;
}

/** Patch that writes every suggestion field (only usable with `fill_missing`). */
export function suggestionPatch(
  suggestion: NonNullable<MachineSuggestions["semantic"]>,
  fields: readonly string[],
): MetadataPatch {
  const patch: MetadataPatch = {};
  for (const field of fields) {
    switch (field) {
      case "summary":
        if (suggestion.summary) patch.summary = suggestion.summary;
        break;
      case "description":
        if (suggestion.description) patch.description = suggestion.description;
        break;
      case "tags":
        if (suggestion.tags.length > 0) patch.tags_add = [...suggestion.tags];
        break;
      case "applicable_scenes":
        if (suggestion.applicable_scenes?.length) patch.applicable_scenes = [...suggestion.applicable_scenes];
        break;
      case "avoid_scenes":
        if (suggestion.avoid_scenes?.length) patch.avoid_scenes = [...suggestion.avoid_scenes];
        break;
      default:
        break;
    }
  }
  return patch;
}

/** Human-readable form of a field value for tables and history diffs. */
export function valueText(value: JsonValue | undefined): string {
  if (value === undefined || value === null) return "（缺失）";
  if (Array.isArray(value)) {
    if (value.length === 0) return "（缺失）";
    return value
      .map((item) =>
        typeof item === "object" && item !== null && "kind" in item && "asset_id" in item
          ? `${String(item.kind)}→${String(item.asset_id)}`
          : String(item),
      )
      .join("、");
  }
  if (typeof value === "object") return JSON.stringify(value);
  return String(value);
}

/** Fields the draft touches relative to the asset, in Core's fixed order. */
export const FIELD_ORDER: readonly DescriptiveField[] = [
  "title",
  "summary",
  "description",
  "category",
  "series",
  "applicable_scenes",
  "avoid_scenes",
  "notes",
  "tags",
  "relations",
];

export function currentFieldText(asset: AssetView, field: string): string {
  return valueText(asset.metadata.fields[field as keyof MetadataFields] as JsonValue | undefined);
}
