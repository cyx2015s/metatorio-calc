import type { CargoKind, CatalogKind, IdWithQuality, Location, Mechanic, MechanicEntry, Suggestion } from "../runtime/types";
import { locationKey } from "./located.ts";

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
  return ["recipe", "process", "mining", "tile-extract", "generator", "fusion-generator",
    "boiler", "reactor", "fusion-reactor", "solar"].includes(kind) ? "台" : "系数";
}

export const mechanicKindLabels: Record<string, string> = {
    ...cargoLabels,
    recipe: "配方",
    process: "脚本设备",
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
    "tile-extract": "地格抽取",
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
  "tile-extract": ["tile", "tile"],
  "tile-dispose": ["item", "item"],
} as const satisfies Record<Mechanic["type"], readonly [CatalogKind, keyof Mechanic, (CatalogKind | "entity")?]>;

export function processLabel(mode: NonNullable<Mechanic["process"]>) {
  return mode.provider + "/" + mode.id + "@" + mode.revision;
}

/** One primary identity for editor selection, icons, quality and group headings. */
export function mechanicPrimary(mechanic: Mechanic) {
  const [kind, field, prototypeKind = kind] = primaryPrototypes[mechanic.type];
  const value = mechanic[field];
  return {
    kind, prototypeKind,
    ...(mechanic.process ? { mode: processLabel(mechanic.process) } : {}),
    name: typeof value === "string" ? value : value?.id ?? "",
    quality: typeof value === "object" ? value?.quality ?? "normal" : "normal",
  };
}

type PrototypeField = (typeof primaryPrototypes)[keyof typeof primaryPrototypes][1] | "machine" | "accumulator" | "process";

function selectionKey(kind: string, field: PrototypeField, value: string | IdWithQuality) {
  return JSON.stringify([kind, field, typeof value === "string" ? value : [value.id, value.quality]]);
}

/** A recommendation can initialise a secondary slot, and its display name
 * need not be the chosen prototype. Never infer a selection from the name. */
export function suggestionSelection({ kind, initial }: Suggestion, machines?: ReadonlyMap<string, IdWithQuality>) {
  function pick(catalog: CatalogKind, field: PrototypeField, value: string | IdWithQuality, label?: string) {
    return {
      catalog, field, label, kind, key: selectionKey(kind, field, value),
      name: typeof value === "string" ? value : value.id,
      quality: typeof value === "string" ? undefined : value.quality,
    };
  }
  if (initial["set-process"]) {
    const mode = processLabel(initial["set-process"]);
    const machine = machines?.get(mode);
    return machine
      ? { ...pick("entity", "process", machine, "设备"), key: selectionKey(kind, "process", mode) }
      : undefined;
  }
  if (initial["set-recipe"]) return pick("recipe", "recipe", initial["set-recipe"], "配方");
  if (initial["set-item"]) return pick("item", kind === "plant" ? "seed" : "item", initial["set-item"], "物品");
  if (initial["set-machine"] && kind !== "unsupported" && kind !== "process") {
    const machine = initial["set-machine"];
    if (kind === "recipe") return pick("machine", "machine", machine, "设备");
    if (kind === "mining") return pick("mining-machine", "machine", machine, "设备");
    if (kind === "tile-extract") return pick("offshore-pump", "machine", machine, "设备");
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
      const value = field === "process" ? m.process && processLabel(m.process) : m[field];
      if (!value || (field !== "process" && !names.has(typeof value === "string" ? value : value.id))) continue;
      const key = selectionKey(m.type, field, value);
      if (!wanted.delete(key)) continue;
      existing.add(key);
      if (!wanted.size) return existing;
    }
  }
  return existing;
}
