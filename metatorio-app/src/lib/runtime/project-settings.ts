import type { AnalysisScope, SettingKey } from "./bindings";
import type { FactoryDocument, OrbitalTransportCosts, PlanningPreferences, ProjectDocument, ProjectSettings } from "./types";

export const DEFAULT_ORBITAL_TRANSPORT_COSTS = {
  rocket_export_per_kg: 64 ** 3,
  orbital_drop_per_stack: 64,
  orbital_drop_spoil_penalty: 64 ** 3,
  item_flow_penalty_per_sec: 0,
} as const satisfies OrbitalTransportCosts;

const planningLabels = {
  preserve_existing_mechanics: "保留已有机制",
  ignore_surface_conditions: "忽略表面条件",
  alternative_count: "备选机器数量",
  machine_preferences: "机器偏好",
  enumerate_modules: "枚举插件",
  enumerate_beacons: "枚举插件塔",
} satisfies Record<keyof PlanningPreferences, string>;

export const settingLabels = {
  time_scale: "时间刻度",
  major_quality: "主品质",
  solver: "线性规划后端",
  quality_limit: "品质上限",
  all_accessible: "无视可达性",
  milestones: "科技里程碑",
  ignore_productivity: "忽略产能加成",
  mining_productivity: "采矿产能",
  recipe_productivity: "配方产能",
  infinite_levels: "无限科技等级",
  ...planningLabels,
  reactor_neighbours: "反应堆邻接数量",
  orbital_transport_costs: "轨道运输与流速成本",
} satisfies Record<SettingKey, string>;

type Overrides = NonNullable<FactoryDocument["overrides"]>;

// Published snapshots are immutable. Keep the settings and planning references
// stable across unrelated row changes so an in-progress analysis can stay open.
function overlay<T extends object>(planning: boolean) {
  const cache = new WeakMap<Overrides, { base: T; value: T }>();
  return (base: T, overrides: Overrides): T => {
    const last = cache.get(overrides);
    if (last?.base === base) return last.value;
    const local = overrides.filter(entry => Object.hasOwn(planningLabels, entry.field) === planning);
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
  return target.universe != null
    ? project.universes?.find(u => u.id === target.universe)
    : project.factories.find(f => f.id === target.factory);
}
