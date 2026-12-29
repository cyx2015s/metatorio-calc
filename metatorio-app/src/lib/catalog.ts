import { PRODUCTION_FORMS } from "./runtime/bindings.ts";

// A catalog is a filtered view of a prototype namespace. Share device
// labels and namespaces across editing, lookup, accessibility and hover.
export type Selector = (typeof PRODUCTION_FORMS)[number]["selectors"][number];
export type CatalogKind = Selector["catalog"] | "module" | "beacon" | "offshore-pump"
  | "technology" | "planet" | "surface" | "quality";
const fields = PRODUCTION_FORMS.flatMap(form =>
  form.selectors.filter(field => field.role !== "process"));
const grades = new Map<string, boolean>(fields.map(field => [field.catalog, field.graded]));
const devices = fields.filter(field => field.role === "machine");
export const deviceCatalogs = new Set<string>(devices.map(field => field.catalog));
const entities = new Set([...deviceCatalogs, "entity", "offshore-pump", "accumulator", "beacon", "resource"]);

export const catalogLabels: Readonly<Record<string, string>> = {
  ...Object.fromEntries(devices.map(field => [field.catalog, field.label])),
  item: "物品", fluid: "流体", recipe: "配方", module: "插件", beacon: "插件塔",
  "offshore-pump": "抽水机", resource: "资源", entity: "实体", technology: "科技",
  planet: "星球", surface: "地表", quality: "品质", tile: "地格", accumulator: "蓄电器",
};

export function prototypeGroup(kind: string) {
  return kind === "module" ? "item" : entities.has(kind) ? "entity" : kind;
}

export function acceptsQuality(kind: string) {
  return grades.get(kind) ?? (kind === "module" || prototypeGroup(kind) === "entity");
}
