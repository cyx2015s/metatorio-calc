import type { CargoKind, CatalogKind, IdWithQuality, Location, Mechanic, MechanicEntry, Suggestion } from "../runtime/types";
import { locationKey } from "./located.ts";
import { processCaption, processKey, type ProcessIndex } from "./processes.ts";

const cargoLabels = {
  "rocket-export": "火箭发运",
  "orbital-drop": "轨道投送",
} satisfies Record<CargoKind, string>;
export const cargoKinds = Object.keys(cargoLabels) as CargoKind[];
export function isCargoKind(kind: Mechanic["type"]): kind is CargoKind {
  return Object.hasOwn(cargoLabels, kind);
}

export function mechanicUnit(kind: Mechanic["type"]) {
  if (isCargoKind(kind)) return "件/s";
  return ["recipe", "process", "mining", "generator", "fusion-generator",
    "boiler", "reactor", "fusion-reactor", "solar"].includes(kind) ? "台" : "系数";
}

export const mechanicKindLabels: Record<string, string> = {
    ...cargoLabels,
    recipe: "配方",
    process: "生产方式",
    mining: "采矿",
    spoil: "变质",
    plant: "种植",
    "item-fuel": "物品燃料",
    "virtual-science": "虚拟科研",
    "item-launch": "发射",
    generator: "发电机",
    boiler: "锅炉",
    reactor: "反应堆",
    "fusion-reactor": "聚变反应堆",
    "fusion-generator": "聚变发电机",
    solar: "太阳能",
    "fluid-fuel": "流体燃料",
    "fluid-heat": "流体热",
    "tile-dispose": "地格销毁",
};

// 目录选择器类别、主原型字段名以及（当不同时的）本地化命名空间。
const primaryPrototypes = {
  recipe: ["recipe", "recipe"],
  process: ["entity", "machine", "entity"],
  mining: ["resource", "resource"],
  spoil: ["item", "item"],
  plant: ["item", "seed"],
  "item-fuel": ["item", "item"],
  "virtual-science": ["item", "item"],
  "item-launch": ["item", "item"],
  "rocket-export": ["item", "item"],
  "orbital-drop": ["item", "item"],
  generator: ["generator", "generator", "entity"],
  "fusion-generator": ["fusion-generator", "generator", "entity"],
  boiler: ["boiler", "boiler", "entity"],
  reactor: ["reactor", "reactor", "entity"],
  "fusion-reactor": ["fusion-reactor", "reactor", "entity"],
  solar: ["solar-panel", "solar_panel", "entity"],
  "fluid-fuel": ["fluid", "fluid"],
  "fluid-heat": ["fluid", "fluid"],
  "tile-dispose": ["item", "item"],
} as const satisfies Record<Mechanic["type"], readonly [CatalogKind, keyof Mechanic, (CatalogKind | "entity")?]>;

export function machineKind(kind: Mechanic["type"]): CatalogKind {
  return kind === "mining" ? "mining-machine" : kind === "process" ? "entity" : "machine";
}

/** One primary identity for editor selection, icons, quality and group headings. */
export function mechanicPrimary(mechanic: Mechanic, processes?: ProcessIndex) {
  const [kind, field, prototypeKind = kind] = primaryPrototypes[mechanic.type];
  const value = mechanic[field];
  return {
    kind, prototypeKind,
    ...(mechanic.process ? { mode: processCaption(mechanic.process, mechanic.machine, processes) } : {}),
    name: typeof value === "string" ? value : value?.id ?? "",
    quality: typeof value === "object" ? value?.quality ?? "normal" : "normal",
  };
}

type PrototypeField = (typeof primaryPrototypes)[keyof typeof primaryPrototypes][1] | "machine" | "accumulator" | "process" | "tile";

function selectionKey(kind: string, field: PrototypeField, value: string | IdWithQuality, mode?: string) {
  return JSON.stringify([kind, field, typeof value === "string" ? value : [value.id, value.quality], mode]);
}

/** A recommendation can initialise a secondary slot, and its display name
 * need not be the chosen prototype. Never infer a selection from the name. */
export function suggestionSelection({ kind, initial }: Suggestion, processes?: ProcessIndex) {
  function pick(catalog: CatalogKind, field: PrototypeField, value: string | IdWithQuality, label?: string, mode?: string) {
    return {
      catalog, field, label, kind, mode, key: selectionKey(kind, field, value),
      name: typeof value === "string" ? value : value.id,
      quality: typeof value === "string" ? undefined : value.quality,
    };
  }
  if (initial["set-process"]) {
    const mode = processKey(initial["set-process"]);
    const option = processes?.get(mode);
    return option
      ? { ...pick("entity", "process", option.machine, "设备", option.caption), key: selectionKey(kind, "process", option.machine, mode) }
      : undefined;
  }
  if (initial["set-recipe"]) return pick("recipe", "recipe", initial["set-recipe"], "配方");
  if (initial["set-item"]) return pick("item", kind === "plant" ? "seed" : "item", initial["set-item"], "物品");
  if (initial["set-machine"] && kind !== "unsupported" && kind !== "process") {
    const machine = initial["set-machine"];
    if (kind === "recipe") return pick("machine", "machine", machine, "设备");
    if (kind === "mining") return pick("mining-machine", "machine", machine, "设备");
    const [catalog, field, namespace] = primaryPrototypes[kind];
    if (namespace === "entity") return pick(catalog, field, machine, "设备");
  }
  if (initial["set-accumulator"]) return pick("accumulator", "accumulator", initial["set-accumulator"], "蓄电器");
  if (initial["set-resource"]) return pick("resource", "resource", initial["set-resource"]);
  if (initial["set-tile"]) return pick("tile", "tile", initial["set-tile"]);
  if (initial["set-fluid"]) return pick("fluid", "fluid", initial["set-fluid"]);
  // Applying other actions (e.g. module changes) requires the World. They
  // can still be sent unchanged, but have no provable prototype match here.
  return undefined;
}

/** Read only the slots actually suggested for each row kind. A recipe
 * appearing on both sides of a flow shares an existence check, not a button. */
export function existingSelections(entries: readonly MechanicEntry[],
  choices: ReadonlyArray<ReturnType<typeof suggestionSelection>>, location?: Location) {
  const slots = new Map<string, Set<PrototypeField>>();
  const names = new Set<string>();
  const wanted = new Set<string>();
  for (const choice of choices) {
    if (!choice) continue;
    names.add(choice.name);
    wanted.add(choice.key);
    const fields = slots.get(choice.kind);
    if (fields) fields.add(choice.field);
    else slots.set(choice.kind, new Set([choice.field]));
  }
  const existing = new Set<string>();
  if (!slots.size) return existing;
  const target = locationKey(location);
  for (const entry of entries) {
    const m = entry.mechanic;
    const fields = slots.get(m.type);
    if (!fields || (target && locationKey(entry.location) !== target)) continue;
    for (const field of fields) {
      const value = field === "process" ? m.machine : m[field];
      if (!value || !names.has(typeof value === "string" ? value : value.id)) continue;
      const key = selectionKey(m.type, field, value, field === "process" && m.process ? processKey(m.process) : undefined);
      if (!wanted.delete(key)) continue;
      existing.add(key);
      if (!wanted.size) return existing;
    }
  }
  return existing;
}
