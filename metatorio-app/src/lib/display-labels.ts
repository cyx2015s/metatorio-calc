import { processIcon, type ProcessIndex } from "./mechanics/processes.ts";
import { prototypeGroup } from "./catalog.ts";
import { mechanicPrimary } from "./mechanics/presentation.ts";
import type { DualVar, IdWithQuality, Mechanic } from "./runtime/types";
export type Localize = (kind: string, name: string) => string;

const flowLabels: Record<string, string> = {
  Unknown: "未指定", Electricity: "电力", Heat: "热量", Resource: "扩展资源",
  HeatAt: "热量", HeatSupply: "外供热量（不限温度）",
  RocketSlotCapacity: "火箭运力（槽位）", RocketWeightCapacity: "火箭运力（重量）",
  ItemFuel: "物品燃料", ItemFuelSupply: "物品燃料供给", FluidFuel: "流体燃料", FluidHeat: "流体热量",
};

/** Only equivalent prototype namespaces may fall back to one another. */
export function lookupName(names: ReadonlyMap<string, string>, kind: string, name: string): string {
  if (kind === "flow") return flowLabels[name] || name;
  const alias = kind === "planet" ? "space-location" : kind === "space-location" ? "planet"
    : prototypeGroup(kind);
  return names.get(`${kind}/${name}`) || (alias !== kind && names.get(`${alias}/${name}`)) || name;
}

/** Short labels for recurring fractions. Selection and matching keep the original number. */
export function heatTemperatureLabel(value: number | null): string {
  if (value === null || !Number.isFinite(value)) return "未知";
  const rounded = Number(value.toFixed(4));
  return rounded === value ? String(value) : `≈${rounded}`;
}

export function flowName(flow: DualVar, localize: Localize): string {
  if (typeof flow === "string") return flowLabels[flow] || flow;
  if (flow.Resource) {
    const { namespace, id, revision } = flow.Resource;
    return `${namespace} · ${id} · v${revision}`;
  }
  if (flow.HeatAt) return `热量（${heatTemperatureLabel(flow.HeatAt.temperature)} ℃）`;
  const key=Object.keys(flow)[0], value=Object.values(flow)[0];
  if (key === "VirtualScience") return `虚拟科研（${localize("item",String(value))}）`;
  if (key === "Item" || key === "Entity") return localize(key.toLowerCase(),(value as IdWithQuality).id);
  if (key === "Fluid") return localize("fluid",(value as {name:string}).name);
  if (key === "Pollution") return `污染（${localize("airborne-pollutant",(value as {name:string}).name)}）`;
  if (key === "Custom") return (value as {name:string}).name; // User text is not a prototype ID.
  return flowLabels[key] || key;
}

export function mechanicPrototype(mechanic: Mechanic, processes?: ProcessIndex): {kind:string;name:string} {
  const { prototypeKind: kind, name } = mechanicPrimary(mechanic);
  if (!name && mechanic.process) {
    const icon = processIcon(processes?.lookup(mechanic.process));
    if (icon) return icon;
  }
  return { kind, name };
}
