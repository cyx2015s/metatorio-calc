import type { Location, MechanicEntry, ResourceId } from '../runtime/types';
import type { ProcessIndex } from './processes';
import { idLabel, idParts, validResourceId } from '../resource-id.ts';

function nonempty(value: unknown) {
  return typeof value === 'string' && value.trim().length > 0;
}

export function validLocation(location?: Location | null): location is Location {
  if (!location || (location.site != null && !nonempty(location.site))) return false;
  if (location.kind === 'custom') return location.site == null && validResourceId(location.id);
  return location.kind === 'space' ? location.orbit == null || nonempty(location.orbit)
    : location.kind === 'planet' && nonempty(location.name);
}

/** A stock belongs to an environment AND a site. Keep both names opaque,
 * independent of display labels, delimiters and JSON property order. */
export function locationKey(location?: Location | null): string {
  if (!location) return '';
  if (location.kind === 'custom') return JSON.stringify([location.kind, idParts(location.id), location.site]);
  return JSON.stringify([location.kind, location.kind === 'planet' ? location.name : location.orbit, location.site]);
}

export const placeKey = (id: ResourceId) => JSON.stringify(idParts(id));

export function locationLabel(location: Location | undefined | null, localize: (kind: string, name: string) => string) {
  if (!location) return '本地';
  if (location.kind === 'custom') {
    const key = placeKey(location.id);
    const title = localize('place', key);
    return title === key ? idLabel(location.id) : title;
  }
  const environment = location.kind === 'planet' ? localize('planet', location.name)
    : location.orbit ? `${localize('space-location', location.orbit)}轨道` : '太空';
  return location.site ? `${environment} · ${location.site}` : environment;
}

export function distinctSite(location: Location) {
  return !!location.site || location.kind === 'custom' || (location.kind === 'space' && !!location.orbit);
}

/** Group grades of the same work and device only at the same site.
 * Keep prototype names opaque, including colons in imported identifiers. */
export function productionGroup({id, location, mechanic: m}: MechanicEntry, merge: boolean, ambient?: Location) {
  return merge && m.recipe
    ? JSON.stringify(["recipe", locationKey(location ?? ambient), m.recipe.id, m.machine?.id])
    : String(id);
}

/** Visit each participating inventory once per row, including empty or
 * idle processes. Port ownership comes from the installed definition. */
export function rowSites(row: MechanicEntry, ambient?: Location, processes?: ProcessIndex): (Location | undefined)[] {
  const {process, peer} = row.mechanic;
  const host = row.location ?? ambient;
  const ports = process && processes?.lookup(process)?.port_locations;
  if (!ports?.length) return peer ? [host, peer] : [host];
  const sites = new Map([[locationKey(host), host]]);
  if (peer) sites.set(locationKey(peer), peer);
  for (const site of ports) sites.set(locationKey(site), site);
  return [...sites.values()];
}

/** A receiving stop finds the same row as its dispatch stop. Selecting
 * either keeps the entire operation and all of its flows in the graph. */
export function visibleRows(entries: MechanicEntry[], ids: number[] | null, location?: Location | null, ambient?: Location, processes?: ProcessIndex) {
  if (ids === null && location === undefined) return entries;
  const selected = ids === null ? null : new Set(ids);
  const place = location === undefined ? null : locationKey(location);
  return entries.filter(row => (!selected || selected.has(row.id)) &&
    (place === null || rowSites(row, ambient, processes).some(site => locationKey(site) === place)));
}
