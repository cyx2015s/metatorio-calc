import type { CatalogIndex, Location, PlanningPreferences, ProductionTable } from "../runtime/types";
import { locationKey, validLocation } from "./located.ts";

export type Destination = "entries" | "inputs";
// undefined clears a filter. null selects stock local to a table without a mapped default.
export type LocationChange = { filter: Location | null | undefined } | { entries: Location | undefined } | { inputs: Location | undefined };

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
    ...(catalog?.logistics_sites ?? []).map(id => ({kind:"custom" as const, id})),
  ];
}

export function initialLocations(choices: readonly Location[]) {
  return { choices, entries: undefined as Location | undefined, inputs: undefined as Location | undefined,
    filter: undefined as Location | null | undefined };
}

type Locations = ReturnType<typeof initialLocations>;

export function inEnvironment(location: Location, environment: Location) {
  if (location.kind === "custom") return locationKey(location) === locationKey(environment);
  return location.kind === "planet"
    ? environment.kind === "planet" && location.name === environment.name
    : environment.kind === "space" && location.orbit === environment.orbit;
}

/** A specified orbit fixes the ground body. Shared space may join planets. */
export function cargoPartner(location: Location, other: Location) {
  if (other.kind === "custom") return false;
  if (other.kind === "planet") {
    return location.kind === "space" && (!location.orbit || location.orbit === other.name);
  }
  return location.kind === "planet" && (!other.orbit || other.orbit === location.name);
}

// Recalculate the large production index only when the rows or their default change.
// A transport counts on the ground. Its other endpoint also makes a site selectable.
export function productionSites(entries: ProductionTable["mechanics"], ambient?: Location) {
  const sites = new Map<string, {location: Location | undefined; count: number}>();
  const home = locationKey(ambient);
  // A process can mention remote inventories independently of its anchor.
  // Only the installed catalog can resolve these ports for natural supply.
  let hasProcesses = false;
  for (const {location, mechanic} of entries) {
    hasProcesses ||= !!mechanic.process;
    const key = location ? locationKey(location) : home;
    const existing = sites.get(key);
    if (existing) existing.count++;
    else sites.set(key, {location: location ?? ambient, count: 1});
    if (mechanic.platform) {
      const key = locationKey(mechanic.platform);
      if (!sites.has(key)) sites.set(key, {location: mechanic.platform, count: 0});
    }
  }
  return {sites, hasProcesses};
}

export function tableSites(table: ProductionTable | null, production = productionSites(table?.mechanics ?? [], table?.default_location)) {
  const sites = new Map(production.sites);
  if (!table) return sites;
  function add(location = table?.default_location) {
    const key = locationKey(location);
    if (!sites.has(key)) sites.set(key, {location, count: 0});
  }
  for (const row of table.targets) add(row.location);
  for (const row of table.external_inputs) add(row.location);
  for (const expression of table.target_expressions) {
    for (const term of expression.terms) add(term.location);
  }
  for (const {metric} of table.budgets ?? []) {
    if (typeof metric === "string") continue;
    if (metric.supply) add(metric.supply.location ?? undefined);
    for (const term of metric.linear?.terms ?? []) add(term.location ?? undefined);
  }
  return sites;
}

export function selectableSites(current: Locations, sites: ReturnType<typeof tableSites>,
    links: PlanningPreferences["orbital_links"] = []) {
  const options = new Map(current.choices.map(p => [locationKey(p), p]));
  const add = (site?: Location) => {
    if (site?.site && current.choices.some(env => inEnvironment(site, env))) options.set(locationKey(site), site);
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
export function chooseLocation(current: Locations, change: LocationChange, ambient?: Location): Locations {
  if ("filter" in change && change.filter === undefined) {
    return current.filter === undefined ? current : {...current, filter: undefined};
  }
  const site = "filter" in change ? change.filter ?? undefined : "entries" in change ? change.entries : change.inputs;
  if (site && (!validLocation(site) || !current.choices.some(env => inEnvironment(site, env)))) return current;
  if ("inputs" in change) return {...current, inputs: site};
  // Changing destination must not create an invisible row. The physical
  // filter can remain while the edit switches between pinned and inherited.
  const filter = "filter" in change ? change.filter :
    locationKey(site ?? ambient) === locationKey(current.filter) ? current.filter : undefined;
  const inputs = "filter" in change || locationKey(current.inputs) === locationKey(current.entries) ? site : current.inputs;
  return {...current, entries: site, inputs, filter};
}
