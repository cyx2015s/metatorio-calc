import type { CatalogKind, IdWithQuality, Location, Mechanic, MechanicEntry, Suggestion } from "../runtime/types";
import { locationKey } from "./located.ts";
import { processCaption, processKey, type ProcessIndex } from "./processes.ts";

import { selectors, selected, type PrototypeField } from "./editor.ts";
export { cargoKinds, isCargoKind, machineKind, mechanicKindLabels, mechanicUnit, mechKindGroups } from "./editor.ts";

/** One primary identity for editor selection, icons, quality and group headings. */
export function mechanicPrimary(mechanic: Mechanic, processes?: ProcessIndex) {
  const field = selectors(mechanic.type)[0];
  const kind = field?.catalog ?? "entity";
  const value = field && selected(mechanic, field.role);
  return {
    role: field?.role, kind, prototypeKind: field?.role === "machine" ? "entity" : kind,
    ...(mechanic.process ? {mode: processCaption(mechanic.process, mechanic.machine, processes)} : {}),
    name: typeof value === "string" ? value : value?.id ?? "",
    quality: typeof value === "object" ? value.quality : "normal",
  };
}

type Slot = Exclude<keyof Mechanic, "type" | "modules">;
type Value = Mechanic[Slot];

function identity(value: Value) {
  if (value && typeof value === "object") {
    if ("provider" in value) return processKey(value);
    if ("quality" in value) return [value.id, value.quality];
  }
  return value;
}

/** Bind the suggested prototype to the same role as the row editor.
 * Other requested settings distinguish e.g. two grades of hot steam on
 * the same turbine. A module edit needs the World, so never claim a
 * match based only on the visible part of such a preset. */
export function suggestionSelection({ preset: { kind, fields } }: Suggestion, processes?: ProcessIndex) {
  const wanted = new Map<Slot, Value>();
  let primary: {catalog: CatalogKind; field: PrototypeField; value: string | IdWithQuality;
    label: string; mode?: string} | undefined;
  for (const {role, catalog, label} of selectors(kind)) {
    for (const {select} of fields) {
      if (select?.role !== role) continue;
      wanted.set(role, select.value);
      if (select.role === "process") {
        const mode = processes?.get(processKey(select.value));
        if (!mode) return;
        primary = {catalog, field: role, value: mode.machine, label: "设备", mode: mode.caption};
      } else {
        primary ??= {catalog, field: role, value: select.value, label: role === "machine" ? "设备" : label};
      }
    }
  }
  if (!primary) return;
  for (const field of fields) {
    for (const slot of ["neighbours", "launch", "fuel"] as const) {
      const v = field[`set-${slot}`];
      if (v !== undefined) wanted.set(slot, v);
    }
    const t = field["set-temperature"];
    if (t) for (const slot of ["input", "output", "heat"] as const) {
      if (t[slot] !== undefined) wanted.set(slot, t[slot]);
    }
  }
  const {value, ...selection} = primary;
  const complete = wanted.size === fields.length;
  if (selection.field === "process") wanted.set("machine", value);
  const slots = [...wanted.keys()];
  const shape = JSON.stringify([kind, slots]);
  return {
    ...selection, kind, slots, shape, complete,
    key: JSON.stringify([shape, [...wanted.values()].map(identity)]),
    name: typeof value === "string" ? value : value.id,
    quality: typeof value === "string" ? undefined : value.quality,
  };
}

/** The user sees the same settings that will be sent to the transaction.
 * A provider note can describe limits or alternative uses of the machine. */
export function presetDetails({preset}: Suggestion, primary: PrototypeField | undefined,
  localize: (kind: string, name: string) => string) {
  const details: string[] = [];
  const grades = {input: "入口温度", output: "出口温度", heat: "供热温度", fuel: "燃料温度"};
  for (const field of preset.fields) {
    const neighbours = field["set-neighbours"];
    if (neighbours !== undefined) details.push(`相邻数 ${neighbours ?? "继承"}`);
    const t = field["set-temperature"];
    if (t) for (const slot of ["input", "output", "heat", "fuel"] as const) {
      const value = t[slot];
      if (value !== undefined) details.push(`${grades[slot]} ${value == null ? "自动" : value + " ℃"}`);
    }
    const choice = field.select;
    if (choice && choice.role !== primary && choice.role !== "process") {
      const selector = selectors(preset.kind).find(s => s.role === choice.role);
      if (!selector) continue;
      const {catalog, label} = selector;
      const v = choice.value;
      const name = localize(catalog, typeof v === "string" ? v : v.id);
      const quality = typeof v === "string" ? "" : `（${localize("quality", v.quality)}）`;
      details.push(`${label} ${name}${quality}`);
    }
  }
  return details.join(" · ");
}

/** One probe per row and requested set of slots, independent of the
 * number of names or of offers for both ports of the same machine. */
export function existingSelections(entries: readonly MechanicEntry[],
  choices: ReadonlyArray<ReturnType<typeof suggestionSelection>>, location?: Location) {
  const shapes = new Map<string, Map<string, Slot[]>>();
  const wanted = new Set<string>();
  for (const choice of choices) {
    if (!choice?.complete) continue;
    wanted.add(choice.key);
    const byShape = shapes.get(choice.kind) ?? new Map<string, Slot[]>();
    byShape.set(choice.shape, choice.slots);
    shapes.set(choice.kind, byShape);
  }
  const existing = new Set<string>();
  if (!wanted.size) return existing;
  const target = locationKey(location);
  for (const entry of entries) {
    const m = entry.mechanic;
    const group = shapes.get(m.type);
    if (!group || (target && locationKey(entry.location) !== target)) continue;
    for (const [shape, slots] of group) {
      const values = slots.map(slot => identity(m[slot]));
      if (values.includes(undefined)) continue; // Absent and automatic (null) differ.
      const key = JSON.stringify([shape, values]);
      if (!wanted.delete(key)) continue;
      existing.add(key);
      if (!wanted.size) return existing;
    }
  }
  return existing;
}
