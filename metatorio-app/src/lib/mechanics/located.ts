import type { CargoKind, Location, MechanicEntry } from '../runtime/types';
import { idLabel, idParts, validResourceId } from '../resource-id.ts';

function nonempty(value: unknown) {
  return typeof value === 'string' && value.trim().length > 0;
}

export function validLocation(location?: Location | null): location is Location {
  if (!location || (location.site != null && !nonempty(location.site))) return false;
  if (location.kind === 'custom') return validResourceId(location.id);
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

export function locationLabel(location: Location | undefined | null, localize: (kind: string, name: string) => string) {
  if (!location) return '本地';
  const environment = location.kind === 'custom' ? idLabel(location.id)
    : location.kind === 'planet' ? localize('planet', location.name)
    : location.orbit ? `${localize('space-location', location.orbit)}轨道` : '太空';
  return location.site ? `${environment} · ${location.site}` : environment;
}

export function distinctSite(location: Location) {
  return !!location.site || location.kind === 'custom' || (location.kind === 'space' && !!location.orbit);
}

export function cargoLabel(transport: CargoKind, ground: Location, platform: Location, localize: (kind: string, name: string) => string) {
  const [from, to] = transport === 'rocket-export' ? [ground, platform] : [platform, ground];
  return `${locationLabel(from, localize)} → ${locationLabel(to, localize)}`;
}

/** Group grades of the same work and device only at the same site.
 * Keep prototype names opaque, including colons in imported identifiers. */
export function productionGroup({id, location, mechanic: m}: MechanicEntry, merge: boolean, ambient?: Location) {
  return merge && m.recipe
    ? JSON.stringify(["recipe", locationKey(location ?? ambient), m.recipe.id, m.machine?.id])
    : String(id);
}

/** 列表与网络共享行筛选。地点切片只看设备所在地点，运输各端的地点另由流筛选匹配。 */
export function visibleRows(entries: MechanicEntry[], ids: number[] | null, location?: Location | null, ambient?: Location) {
  if (ids === null && location === undefined) return entries;
  const selected = ids === null ? null : new Set(ids);
  const place = location === undefined ? null : locationKey(location);
  return entries.filter(row => (!selected || selected.has(row.id)) &&
    (place === null || locationKey(row.location ?? ambient) === place));
}
