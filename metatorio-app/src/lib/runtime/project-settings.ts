import { SETTINGS_CATALOG, type AnalysisScope, type InspectionControl, type InspectionSettings, type SettingKey } from "./bindings.ts";
import type { ProductionTable, OrbitalTransportCosts, PlanningPreferences, ProjectDocument, ProjectSettings, SettingAction } from "./types";

export const DEFAULT_ORBITAL_TRANSPORT_COSTS = {
  rocket_export_per_kg: 64 ** 3,
  orbital_drop_per_stack: 64,
  orbital_drop_spoil_penalty: 64 ** 3,
  item_flow_penalty_per_sec: 0,
} as const satisfies OrbitalTransportCosts;

// The same registry that decodes overrides also supplies editor metadata.
// A planning field can affect the LP (e.g. surface conditions), so its place
// in a saved projection is deliberately independent of its impact.
type Entry = (typeof SETTINGS_CATALOG)[number];
export const settingLabels = Object.fromEntries(SETTINGS_CATALOG.map(e => [e.field, e.label])) as
  Record<Entry["field"], string> satisfies Record<SettingKey, string>;
const planningFields = new Set<SettingKey>(SETTINGS_CATALOG.filter(e => e.planning).map(e => e.field));

type Toggle = Extract<Entry, { toggle: object }>;
export const toggles = Object.fromEntries(SETTINGS_CATALOG
  .filter((e): e is Toggle => e.toggle !== null)
  .map(e => [e.field, e.toggle])) as { [T in Toggle as T["field"]]: T["toggle"] };
export const planningToggles = SETTINGS_CATALOG.filter(
  (e): e is Extract<Toggle, { planning: true }> => e.planning && e.toggle !== null,
);

// Only registered whole-value edits are allowed. Keep the field and
// its value paired, including an explicit null quality limit.
export type DirectSetting = Extract<SettingAction, { "set-value": unknown }>["set-value"];

/** Compare the same effective text we show, including explicit false and null. */
export function inspectionValue(control: InspectionControl, project?: InspectionSettings, local?: InspectionSettings) {
  return local?.[control.field] ?? project?.[control.field] ?? control.default_json;
}

export function toggleSetting(field: Toggle["field"], value: boolean): DirectSetting {
  return { field, value };
}

type Overrides = NonNullable<ProductionTable["overrides"]>;

// Published snapshots are immutable. Keep the settings and planning references
// stable across unrelated row changes so an in-progress analysis can stay open.
function overlay<T extends object>(planning: boolean) {
  const cache = new WeakMap<Overrides, { base: T; value: T }>();
  return (base: T, overrides: Overrides): T => {
    const last = cache.get(overrides);
    if (last?.base === base) return last.value;
    const local = overrides.filter(entry => planningFields.has(entry.field) === planning);
    let value = base;
    if (local.length) {
      // A local null, false, zero or empty list overrides the project too.
      value = { ...base, ...Object.fromEntries(local.map(entry => [entry.field, entry.value])) };
      const keys = Object.keys(value) as (keyof T)[];
      if (last && keys.length === Object.keys(last.value).length && keys.every(k => value[k] === last.value[k])) {
        value = last.value;
      }
    }
    cache.set(overrides, { base, value });
    return value;
  };
}
const scopedSettings = overlay<ProjectSettings>(false);
const scopedPlanning = overlay<PlanningPreferences>(true);

export function effectiveProject(project: ProjectDocument, overrides?: Overrides): ProjectDocument {
  if (!overrides?.length) return project;
  return {
    ...project,
    settings: scopedSettings(project.settings, overrides),
    planning: scopedPlanning(project.planning, overrides),
  };
}

export function scopeDocument(project: ProjectDocument | null, target: AnalysisScope | null) {
  if (!project || !target) return null;
  return (target.universe != null
    ? project.universes?.find(u => u.id === target.universe)
    : project.factories.find(f => f.id === target.factory)) ?? null;
}
