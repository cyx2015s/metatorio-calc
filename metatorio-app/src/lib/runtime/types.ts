// 协议类型由 Rust 自动生成；本文件仅包含前端投影与辅助类型。
import type * as Wire from "./bindings";
import { prototypeGroup } from "../catalog.ts";
export type { CatalogKind } from "../catalog.ts";
// 去掉可选 never 互斥标记，便于用 `in` 收窄 action 变体类型。
type Variant<T> = T extends readonly unknown[] ? { [K in keyof T]: Variant<T[K]> } : T extends object ? { [K in keyof T as undefined extends T[K] ? Exclude<T[K], undefined> extends never ? never : K : K]: Variant<T[K]> } : T;
export type ProjectId = Wire.ProjectId;
export type MechanicId = Wire.MechanicId;
export type TargetId = Wire.TargetId;
export type ExternalInputId = Wire.ExternalInputId;
export type TargetExpressionId = Wire.TargetExpressionId;
export type TargetTermId = Wire.TargetTermId;
export type IdWithQuality = Wire.IdWithQuality;
export type DualVar = Wire.DualVar_Serialize;
export type FlowChannel = Wire.FlowChannel;
export type ApplicationAction = Variant<Wire.ApplicationAction_Deserialize>;
export type TimeScale = Wire.TimeScale;
export type Accessible = Wire.Accessible;
export type AppMessage = Variant<Wire.AppMessage_Deserialize>;
export type ProjectAction = Extract<AppMessage, { scope: "project" }>["action"]["action"];
export type SettingAction = Extract<AppMessage, { scope: "settings" }>["action"]["action"];
export type MechanicKind = Wire.MechanicKind;
export type MechanicAction = Variant<Wire.MechanicAction_Deserialize>;
export type ModuleAction = Variant<Wire.ModuleAction_Deserialize>;
export type PlanningAction = Extract<SettingAction, { planning: unknown }>["planning"];
export type ScopeAction = Variant<Wire.ScopeAction_Deserialize>;
export type SolveAction = Wire.SolveAction;
export type CleanupAction = Wire.CleanupAction;
export type PlanningPreferences = Wire.PlanningPreferences_Serialize;
export type BeaconLayoutStrategy = Wire.BeaconLayoutStrategy;
export type AutoBeaconPlan = Wire.AutoBeaconPlan_Serialize;
export type FactoryClusterMember = Wire.FactoryClusterMember;
export type FactoryClusterZone = Wire.FactoryClusterZone_Serialize;
export type FactoryClusterReport = Wire.FactoryClusterReport_Serialize;
export type Milestone = Wire.Milestone_Serialize;
export type RecipeProductivity = Wire.RecipeProductivity_Serialize;
export type InfiniteTechLevel = Wire.InfiniteTechLevel_Serialize;
export type ProductivityView = Wire.ProductivityView_Serialize;
export type RecipeProductivityView = Wire.RecipeProductivityView;
export type OrbitalTransportCosts = Wire.OrbitalTransportCosts_Serialize;
export type ProjectSettings = Wire.ProjectSettings_Serialize;
export type LpSolver = Wire.LpSolver;
export type Location = Wire.Location;
export type Resource = Wire.Resource_Serialize;
export type Suggestion = Wire.Suggestion_Serialize;
export type BeaconConfig = Wire.BeaconConfig_Serialize;
export type ModuleConfig = Wire.ModuleConfig_Serialize;
export type Fuel = Wire.Fuel_Deserialize;
export type DispatchResult = Wire.DispatchResult_Serialize;
export type HistoryFocus = Wire.HistoryFocus_Serialize;
export type HistoryStatus = Wire.HistoryStatus_Serialize;
export type SolveResult = Wire.SolveResult_Serialize;
export type RuntimeDiagnostic = Wire.Diagnostic_Serialize;
export type SolveDiagnostics = Wire.SolveDiagnostics_Serialize;
export type MechanicSolution = Wire.MechanicSolution_Serialize;
export type ResourceBalance = Wire.ResourceBalance_Serialize;
export type SolarBalance = Wire.SolarBalance;
export type ModuleReception = Wire.ModuleReception;
export type ContextInfo = Wire.ContextInfo_Serialize;
export type ContextList = Wire.ContextList_Serialize;
export type TileCapabilities = Wire.TileCapabilities_Serialize;
export type CalculationStat = Wire.CalculationStat;
export type CalculationDetail = Wire.CalculationDetail_Serialize;
export type IndexEntry = Wire.IndexEntry_Serialize;
export type CatalogIndex = Wire.CatalogIndex_Serialize;
export type FlowAmount = Wire.FlowAmount_Serialize;
export type PrototypeDetail = Wire.PrototypeDetail_Serialize;
export type EditorFacts = NonNullable<Awaited<ReturnType<typeof import("./bindings").commands.editorFacts>>>;
export type AutoPlanProgress = Wire.AutoPlanProgressEvent_Serialize;
// Every editor reads the exact same sparse role record, including cargo.
// A missing field, explicit null and a numeric zero carry distinct meanings.
export type MechanicEntry = Wire.ProductionRow_Serialize;
export type Mechanic = MechanicEntry["mechanic"];
export type CargoKind = Wire.Transport;
export type AppDocument = Wire.EditorDocument_Serialize;
export type ProjectDocument = AppDocument["projects"][number];
export type ProductionTable = ProjectDocument["scopes"][number];
export type FlowTarget = ProductionTable["targets"][number];
export type TargetExpression = ProductionTable["target_expressions"][number];
export type TargetTerm = TargetExpression["terms"][number];
export type ExternalInput = ProductionTable["external_inputs"][number];

export function itemOf(flow: DualVar): IdWithQuality | undefined {
  if (flow !== null && typeof flow === "object" && "Item" in flow) {
    return flow.Item as IdWithQuality;
  }
  return undefined;
}

/** 流的品质（Item/Entity 且非 normal 时返回；否则 null）。 */
export function flowQuality(flow: DualVar): string | null {
  if (flow !== null && typeof flow === "object") {
    const record = flow as Record<string, unknown>;
    const key = Object.keys(record)[0];
    const value = record[key];
    if (value !== null && typeof value === "object") {
      const inner = value as { quality?: string };
      if (inner.quality && inner.quality !== "normal") return inner.quality;
    }
  }
  return null;
}

export type ResourceId = Wire.ResourceId;

// 只映射真实原型。扩展资源保留完整契约，电和热没有原型名称。
const tags = {
  item: "Item", fluid: "Fluid", recipe: "Recipe", technology: "Tech", planet: "Planet",
  quality: "Quality", "space-location": "Space", entity: "Entity",
} as const satisfies Record<string, Exclude<keyof Exclude<Accessible, string>, "Resource">>;

export function accessibleTagFor(kind: string) {
  const group = prototypeGroup(kind);
  return Object.hasOwn(tags, group) ? tags[group as keyof typeof tags] : null;
}

export function prototypeMilestone(kind: string, name: string): Accessible {
  const tag = accessibleTagFor(kind);
  if (!tag) throw new Error(`目录 ${kind} 没有对应的里程碑`);
  const node: Partial<Record<typeof tag, string>> = { [tag]: name };
  return node as Accessible;
}

export function milestonePrototype(node: Accessible) {
  if (typeof node !== "string") {
    for (const [kind, tag] of Object.entries(tags)) {
      const name = node[tag];
      if (name != null) return { kind, name };
    }
  }
  return null;
}
