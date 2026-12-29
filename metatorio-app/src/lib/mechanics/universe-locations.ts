import type { CatalogIndex, Location } from "../runtime/types";
import { locationKey } from "./located.ts";

export type Destination = "entries" | "inputs";
export type LocationChange = { filter: Location | null } | { entries: Location } | { inputs: Location };

// The catalog can be large. Share this list across cards and scopes and
// keep old, unresolved row locations out of the choices for new entries.
export function planetChoices(catalog: CatalogIndex | null): Location[] {
  const names = new Set<string>();
  for (const entry of catalog?.entries ?? []) {
    if (entry.kind === "planet" && entry.name) names.add(entry.name);
  }
  return Array.from(names, name => ({ kind: "planet", name }));
}

export function initialLocations(planets: readonly Location[]) {
  const choices: readonly Location[] = [...planets, { kind: "space" }];
  const entries = planets.find(p => p.kind === "planet" && p.name === "nauvis") ?? choices[0];
  return { choices, entries, inputs: entries, filter: null as Location | null };
}

type Locations = ReturnType<typeof initialLocations>;

/** A scope pill chooses the working site. A supply picker can then
 * override just the input destination. "All" changes visibility only. */
export function chooseLocation(current: Locations, change: LocationChange): Locations {
  const site = "filter" in change ? change.filter : "entries" in change ? change.entries : change.inputs;
  if (!site) return current.filter ? { ...current, filter: null } : current;
  const choice = current.choices.find(p => locationKey(p) === locationKey(site));
  if (!choice) return current;
  if ("inputs" in change) return { ...current, inputs: choice };
  // Changing the destination while filtered must not create an invisible
  // row. A new site may not have any rows (or a scope pill) yet.
  const filter = "filter" in change || choice === current.filter ? choice : null;
  const inputs = "filter" in change || current.inputs === current.entries ? choice : current.inputs;
  return { ...current, entries: choice, inputs, filter };
}
