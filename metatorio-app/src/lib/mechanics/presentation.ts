import type { CargoKind, CatalogKind, IdWithQuality, Location, Mechanic, MechanicEntry, Suggestion } from "../runtime/types";
import { locationKey } from "./located.ts";
import { processCaption, processKey, type ProcessIndex } from "./processes.ts";

import { machineKind, selectors, selected, type PrototypeField } from "./editor.ts";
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
  if (initial["set-item"]) return pick("item", "item", initial["set-item"], "物品");
  if (initial["set-machine"] && selectors(kind).some(s => s.role === "machine")) {
    return pick(machineKind(kind), "machine", initial["set-machine"], "设备");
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
      const value = selected(m, field);
      if (!value || !names.has(typeof value === "string" ? value : value.id)) continue;
      const key = selectionKey(m.type, field, value, field === "process" && m.process ? processKey(m.process) : undefined);
      if (!wanted.delete(key)) continue;
      existing.add(key);
      if (!wanted.size) return existing;
    }
  }
  return existing;
}
