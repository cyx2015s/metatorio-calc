import { presentFlow, isEnergyFlow } from "../../dual-var.ts";
import { resourceOf, sourceFlow } from "../../flow-key.ts";
import { groupModules, installedModules } from "../../mechanics/inventory.ts";
import { dimensionLabel } from "../../resource-id.ts";
import { locationKey, locationLabel } from "../../mechanics/located.ts";
import { mechanicPlace, mechanicPrimary } from "../../mechanics/presentation.ts";
import { processCaption, type ProcessIndex } from "../../mechanics/processes.ts";
import type { Localize } from "../../display-labels.ts";
import type { IdWithQuality, Location, ModuleConfig } from "../../runtime/types";
import type {
  Budget_Serialize as Budget, Indicator_Serialize as Indicator,
  LinearTerm_Serialize as LinearTerm,
  PlanUsage_Serialize as Usage, RecipePrice_Serialize as Recipe,
  RecipeStatus, Resource_Serialize as Resource,
} from "../../runtime/bindings";

export const states: Record<RecipeStatus, string> = {
  opportunity: "可能改善", "missing-price": "缺少影子价",
  used: "已采用", marginal: "临界", loss: "亏模", unpriced: "无可比价", numerical: "数值异常",
};

export const explanation: Record<RecipeStatus, string> = {
  opportunity: "按当前影子价格，新增这项配置的检验数为负。退化或其他约束可能使成本保持不变，请扩大候选集后重算。",
  "missing-price": "当前工厂没有为部分输入或输出定价。仅列出已知项，不推算检验数或亏模度。",
  used: "本次最优解使用了这个配置，检验数在容差内为零。",
  marginal: "未采用，检验数在容差内为零。能否替换还取决于其他约束。",
  loss: "本次最优解未采用这个配置。强制增加一单位活动，目标成本的增量至少为检验数（在数值容差内）。",
  unpriced: "没有足够的正计价收益或负担，保留检验数，不计入亏模比例。",
  numerical: "检验数或互补性超出容差，请检查模型尺度和求解精度。",
};

const numeric = new Intl.NumberFormat("zh-CN", { maximumSignificantDigits: 6 });
export function fmt(n?: number | null): string {
  if (n == null || !Number.isFinite(n)) return "—";
  if (n === 0) return "0";
  return Math.abs(n) < 1e-4 || Math.abs(n) >= 1e10 ? n.toExponential(3) : numeric.format(n);
}

export const signed = (n: number) => (n > 0 ? "+" : "") + fmt(n);
export const percent = (n: number | null) => n === null ? "—"
  : n > 0 && n < 0.00005 ? "<0.01%" : n < 0 && n > -0.00005 ? ">−0.01%" : (n * 100).toFixed(2) + "%";

export function place(location: Location | null, name: Localize) {
  return location ? locationLabel(location, name) + " · " : "";
}

export function resourceLabel(resource: Resource, name: Localize) {
  const f = presentFlow(resource.flow, name);
  const qualifiers = f.quality === "normal" ? [] : f.qualifiers;
  return place(resource.location, name) + [...new Set([f.label, f.badge, ...qualifiers, dimensionLabel(resource.dimensions)].filter(Boolean))].join(" · ");
}

export function qualityName(kind: string, item: IdWithQuality, name: Localize) {
  const q = item.quality === "normal" ? "" : ` · ${name("quality", item.quality)}`;
  return name(kind, item.id) + q;
}

export function modulesLabel(config: ModuleConfig, name: Localize) {
  const local = groupModules(config.modules);
  const towers = config.beacons.filter(b => b.count > 0).map(b => ({ ...b, groups: groupModules(b.modules) }));
  // Translation can collapse two IDs or two qualities. Detect those collisions
  // across this whole setup, without counting a repeated ID as a new variant.
  const labels = new Map<string, string>();
  const owners = new Map<string, string | null>();
  for (const groups of [local, ...towers.map(t => t.groups)]) {
    for (const { key, item } of groups) {
      if (labels.has(key)) continue;
      const label = qualityName("module", item, name);
      labels.set(key, label);
      owners.set(label, owners.has(label) ? null : key);
    }
  }
  const describe = ({ key, item, count }: typeof local[number]) => {
    const label = labels.get(key)!;
    const suffix = owners.get(label) === null ? ` [${item.id} · ${item.quality}]` : "";
    return `${label}${suffix} ×${count}`;
  };
  const parts = local.map(describe);
  for (const b of towers) {
    parts.push(`${qualityName("beacon", b.beacon, name)} ×${b.count}（${b.groups.map(describe).join("、")}）`);
  }
  return parts.join("、");
}

export function usageLabel(entry: Usage, name: Localize, processes?: ProcessIndex) {
  const {location, mechanic: m} = entry.column;
  const address = mechanicPlace(m, location, name, processes);
  const proto = mechanicPrimary(m, processes);
  const pieces = proto.name ? [qualityName(proto.prototypeKind, { id: proto.name, quality: proto.quality }, name)] : [];
  if (proto.mode) pieces.unshift(proto.tile ? proto.mode + " · " + name("tile", proto.tile) : proto.mode);
  if (m.machine && proto.prototypeKind !== "entity") pieces.push(qualityName("machine", m.machine, name));
  if (m.modules) pieces.push(modulesLabel(installedModules(m.modules, entry.reception), name));
  return [address,...pieces].filter(Boolean).join(" · ");
}

/** Choices and labels follow the purchase ledger. The original budget still
 * owns its spelling for both draft edits and the optimistic write guard. */
export function metricChoice(metric: Indicator): Indicator {
  if (typeof metric === "string" || !metric.supply) return metric;
  const { flow } = metric.supply;
  const purchase = sourceFlow(flow);
  return purchase === flow ? metric : { supply: { ...metric.supply, flow: purchase } };
}

export function metricLabel(metric: Indicator, name: Localize, ambient?: Location): string {
  const m = metricChoice(metric);
  if (typeof m === "string") return {
    cost: "总成本", "external-cost": "外部输入成本", power: "总用电 · MW", machines: "设备总数 · 台",
  }[m];
  if (m.machine) return qualityName("machine", m.machine, name) + " · 台";
  if (m.supply) return `外供 ${resourceLabel(resourceOf(m.supply, ambient), name)} · ${isEnergyFlow(m.supply.flow) ? "MW" : "/s"}`;
  if (m.linear) return `${m.linear.label} · ${m.linear.unit} · ${m.linear.id}`;
  return `净排放 ${name("airborne-pollutant", m.pollution!)} · /s`;
}

export function termLabel({ measure: m, factor, location: site, dimensions }: LinearTerm, name: Localize, processes?: ProcessIndex, ambient?: Location) {
  const location = site ?? ambient ?? null;
  // Preserve the author's factor exactly, even when it is very small.
  const weight = `${factor} × `;
  if (m.machine) return weight + place(location, name) + "设备台数 · " + qualityName("machine", m.machine, name);
  if (m.recipe) return weight + place(location, name) + "配方运行台数 · " + qualityName("recipe", m.recipe, name);
  if (m.process) {
    const equipment = qualityName("machine", m.process.machine, name);
    const recipe = qualityName("recipe", m.process.recipe, name);
    return weight + place(location, name) + equipment + " · " + recipe + " · 台";
  }
  if (m.mode) {
    const option = processes?.lookup(m.mode);
    const label = option?.machine ? option.caption + " · " + qualityName("entity", option.machine, name)
      : option?.caption ?? processCaption(m.mode, undefined, processes);
    const tile = m.mode.tile ? " · " + name("tile", m.mode.tile) : "";
    return weight + place(location, name) + label + tile + " · " + (option?.machine ? "台" : "系数");
  }
  const flow = m.supply ?? m["net-input"] ?? m["net-output"]!;
  const kind = m.supply ? "外供" : m["net-input"] ? "逐机制净消耗" : "逐机制净产出";
  return weight + kind + " · " + resourceLabel({ location, flow, dimensions }, name) + (isEnergyFlow(flow) ? " · MW" : " · /s");
}

export function budgetText(b: Budget, name: Localize, ambient?: Location) {
  return (b.min == null ? "" : fmt(b.min) + " ≤ ") + metricLabel(b.metric, name, ambient)
    + (b.max == null ? "" : " ≤ " + fmt(b.max))
    + (b.penalty == null ? "" : " · 超限单价 " + fmt(b.penalty));
}

export function validateBudget(b: Budget): string | undefined {
  if (b.min == null && b.max == null) return "请填写下限或上限";
  if ([b.min, b.max, b.penalty].some(n => n != null && !Number.isFinite(n))) return "预算和罚值应为有限数";
  if (b.min != null && b.max != null && b.min > b.max) return "下限超过上限";
  if (b.penalty != null && (b.penalty <= 0 || b.metric === "cost")) return "罚值须为正，总成本仅支持硬约束";
}

// Compare configurations only within a single recipe, location and quality.
// Do not treat a missing ratio as either 0% or 100%.
export function recipeGroup(row: Recipe) {
  return JSON.stringify([locationKey(row.location), row.recipe.id, row.recipe.quality]);
}

export function bestRows(rows: Recipe[]) {
  const best = new Map<string, Recipe>();
  for (const row of rows) {
    const key = recipeGroup(row);
    const previous = best.get(key);
    if (!previous || compareConfig(row, previous) < 0) best.set(key, row);
  }
  return Array.from(best.values());
}

function compareConfig(a: Recipe, b: Recipe) {
  if (a.status === "opportunity" || b.status === "opportunity") {
    if (a.status !== b.status) return a.status === "opportunity" ? -1 : 1;
  }
  if (a.status === "used" && b.status === "used") return (b.amount ?? 0) - (a.amount ?? 0) || a.id - b.id;
  return Number(b.status === "used") - Number(a.status === "used")
    || (a.loss ?? Infinity) - (b.loss ?? Infinity)
    || (b.amount ?? 0) - (a.amount ?? 0)
    || (a.reduced_cost ?? Infinity) - (b.reduced_cost ?? Infinity)
    || a.id - b.id;
}

export function differences<T>(before: T[], after: T[], key: (entry: T) => string | number, value: (entry: T) => number | null) {
  const rows = new Map<string | number, { entry: T; from: number; to: number }>();
  for (const entry of before) rows.set(key(entry), { entry, from: value(entry) ?? 0, to: 0 });
  for (const entry of after) rows.set(key(entry), { entry, from: rows.get(key(entry))?.from ?? 0, to: value(entry) ?? 0 });
  return Array.from(rows.values()).map(row => ({ ...row, delta: row.to - row.from }))
    .sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta));
}

export function chartAxis(values: number[]) {
  const start = Math.min(...values);
  const end = Math.max(...values);
  const span = end - start;
  return {
    ticks: span === 0 ? [start] : [0, 1, 2, 3, 4].map(i => start + i * span / 4),
    position: (value: number) => span === 0 ? 50 : 100 * (value - start) / span,
  };
}

// Keep data vertices at their exact coordinates. For nearby vertices, fan
// out only the numbered controls and connect them back to the line.
export function markerOffsets(positions: { x: number; y: number }[], width: number, height: number) {
  const offsets = positions.map(() => ({ dx: 0, dy: 0 }));
  for (let start = 0; start < positions.length;) {
    let end = start + 1;
    while (end < positions.length &&
      Math.hypot((positions[end].x - positions[end-1].x) * width / 100,
        (positions[end].y - positions[end-1].y) * height / 100) < 17) end++;
    if (end > start + 1 && end - start <= 12) {
      const cols = Math.min(end - start, 4);
      const middle = (positions[start].x + positions[end-1].x) / 2;
      const center = Math.max(0, Math.min(cols - 1, middle < 14 ? 0 : middle > 86 ? cols - 1 : (cols - 1) / 2));
      const direction = positions[start].y < 50 ? -1 : 1;
      for (let i = start; i < end; ++i) {
        offsets[i] = { dx: ((i - start) % cols - center) * 27,
          dy: direction * (28 + Math.floor((i-start)/cols) * 27) };
      }
    }
    start = end;
  }
  return offsets;
}
