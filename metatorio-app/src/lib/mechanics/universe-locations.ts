import type { CatalogIndex, Location, PlanningPreferences, ProductionTable } from "../runtime/types";
import { locationKey, validLocation } from "./located.ts";

export type Destination = "entries" | "inputs";
export type LocationChange = { filter: Location | null } | { entries: Location } | { inputs: Location };

// A space-location may be orbited without being landable. Only consult
// actual prototypes, never the auxiliary translation dictionary.
export function environments(catalog: CatalogIndex | null): Location[] {
  const planets = new Set<string>(), orbits = new Set<string>();
  for (const entry of catalog?.entries ?? []) {
    if (!entry.name) continue;
    if (entry.kind === "planet") planets.add(entry.name);
    if (entry.kind === "planet" || entry.kind === "space-location") orbits.add(entry.name);
  }
  return [
    ...Array.from(planets, name => ({ kind: "planet" as const, name })),
    { kind: "space" },
    ...Array.from(orbits, orbit => ({ kind: "space" as const, orbit })),
  ];
}

export function initialLocations(choices: readonly Location[]) {
  const entries = choices.find(p => p.kind === "planet" && p.name === "nauvis") ?? choices[0];
  return { choices, entries, inputs: entries, filter: null as Location | null };
}

type Locations = ReturnType<typeof initialLocations>;

export function inEnvironment(location: Location, environment: Location) {
  return location.kind === "planet"
    ? environment.kind === "planet" && location.name === environment.name
    : environment.kind === "space" && location.orbit === environment.orbit;
}

/** A specified orbit fixes the ground body. Shared space may join planets. */
export function cargoPartner(location: Location, other: Location) {
  if (other.kind === "planet") {
    return location.kind === "space" && (!location.orbit || location.orbit === other.name);
  }
  return location.kind === "planet" && (!other.orbit || other.orbit === location.name);
}

/** Count a transport only on the ground. Also expose its platform to
 * other pickers, even if nothing is yet built or ordered there. */
export function tableSites(table: ProductionTable | null) {
  const sites = new Map<string, {location: Location; count: number}>();
  if (table?.id.universe == null) return sites;
  function add(location?: Location | null, count = 0) {
    if (!location) return;
    const key = locationKey(location), previous = sites.get(key);
    if (previous) previous.count += count;
    else sites.set(key, {location, count});
  }
  for (const row of table.mechanics) {
    add(row.location, 1);
    add(row.mechanic.platform);
  }
  for (const row of table.targets) add(row.location);
  for (const row of table.external_inputs) add(row.location);
  for (const expression of table.target_expressions) {
    for (const term of expression.terms) add(term.location);
  }
  for (const {metric} of table.budgets ?? []) {
    if (typeof metric === "string") continue;
    add(metric.supply?.location);
    for (const term of metric.linear?.terms ?? []) add(term.location);
  }
  if (sites.size) add({kind: "space"});
  return sites;
}

export function selectableSites(current: Locations, sites: ReturnType<typeof tableSites>,
    links: PlanningPreferences["orbital_links"] = []) {
  const options = new Map(current.choices.map(p => [locationKey(p), p]));
  const add = (site: Location) => {
    if (site.site && current.choices.some(env => inEnvironment(site, env))) options.set(locationKey(site), site);
  };
  for (const {location} of sites.values()) add(location);
  // Configured links make endpoints reusable, but do not by themselves
  // amount to active rows, implicit purchases or manual transport.
  for (const {ground, platform} of links) {
    add(ground);
    add(platform);
  }
  add(current.entries);
  add(current.inputs);
  return [...options.values()];
}

/** A scope pill chooses the working site. A supply picker can then
 * override just the input destination. "All" changes visibility only. */
export function chooseLocation(current: Locations, change: LocationChange): Locations {
  const site = "filter" in change ? change.filter : "entries" in change ? change.entries : change.inputs;
  if (!site) return current.filter ? { ...current, filter: null } : current;
  if (!validLocation(site) || !current.choices.some(env => inEnvironment(site, env))) return current;
  if ("inputs" in change) return { ...current, inputs: site };
  // Changing the destination while filtered must not create an invisible
  // row. A new site may not have any rows (or a scope pill) yet.
  const filter = "filter" in change || locationKey(site) === locationKey(current.filter) ? site : null;
  const inputs = "filter" in change || locationKey(current.inputs) === locationKey(current.entries) ? site : current.inputs;
  return { ...current, entries: site, inputs, filter };
}
