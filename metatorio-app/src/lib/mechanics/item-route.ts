import type { Localize } from "../display-labels";
import type { Location, Mechanic, PlanningPreferences } from "../runtime/types";
import { dimensionLabel } from "../resource-id.ts";
import { locationKey, locationLabel } from "./located.ts";
import { cargoPartner } from "./locations.ts";
import { matchesProcess, type ProcessIndex, type ProcessOption } from "./processes.ts";

export type ItemRoute = NonNullable<ProcessOption["route"]>;
export type Endpoints = { location?: Location; peer: Location };

/** The nominal payload is orthogonal to static ports: a process may itself
 * consume some of the material it ships. Never infer this from net flow. */
export function shipmentRate(m: Mechanic, load: number | null, catalog: ProcessIndex) {
  if (!m.process || !m.peer || load == null) return;
  const option = catalog.lookup(m.process);
  if (!option || !matchesProcess(option, m.machine) || option.route?.rate == null) return;
  const rate = load * option.route.rate;
  return Number.isFinite(rate) ? rate : undefined;
}

/** Manual routes are not restricted by the planning network. Only prefill
 * a counterpart when it is unambiguous for this exact station. */
export function linkedStation(site?: Location | null, links?: PlanningPreferences["orbital_links"]) {
  if (!site || !links?.length || site.kind === "custom") return;
  const anchor = locationKey(site);
  let match: Location | undefined;
  for (const {ground, platform} of links) {
    if (locationKey(site.kind === "planet" ? ground : platform) !== anchor) continue;
    const next = site.kind === "planet" ? platform : ground;
    if (match && locationKey(match) !== locationKey(next)) return "choose" as const;
    match = next;
  }
  return match;
}

/** Stay relative if the default already satisfies the installation.
 * An explicit address stays explicit, including when changing hosts. */
export function installationSite(required: Location | null | undefined, location?: Location, ambient?: Location) {
  return required && locationKey(location ?? ambient) !== locationKey(required) ? required : location;
}

/** A peer never selects an unrelated planet. In that case ask for a host. */
export function endpoints(route: ItemRoute, location?: Location, ambient?: Location, savedPeer?: Location): Endpoints {
  if (route.fixed) {
    const { host, peer } = route.fixed;
    return { location: installationSite(host, location, ambient), peer };
  }
  const site = location ?? ambient;
  const peer = savedPeer?.kind === "space" ? savedPeer : site?.kind === "space" ? site : {kind:"space" as const};
  return { location: location?.kind === "planet" ? location : undefined, peer };
}

export function missingHost(route: ItemRoute, ends: Endpoints, ambient?: Location) {
  if (route.fixed) return false;
  const site = ends.location ?? ambient;
  return !site || site.kind !== "planet" || !cargoPartner(site, ends.peer);
}

export function portLabel(port: ItemRoute["input"], host: Location | undefined, peer: Location | undefined, localize: Localize) {
  const location = port.end === "host" ? host : peer;
  return [location ? locationLabel(location, localize) : port.end === "host" ? "待选地面" : "待选平台", dimensionLabel(port.dimensions)].filter(Boolean).join(" · ");
}

export function routeLabel(route: ItemRoute | undefined, host: Location | undefined, peer: Location | undefined, localize: Localize) {
  if (!route) return locationLabel(host, localize) + " ↔ " + locationLabel(peer, localize);
  return [route.input, route.output].map(port => portLabel(port, host, peer, localize)).join(" → ");
}
