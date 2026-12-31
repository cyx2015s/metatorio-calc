import type { Location, MechanicEntry } from '../runtime/types';

export function validLocation(site?: Location | null): site is Location {
  return site?.kind === 'space' || (site?.kind === 'planet' && typeof site.name === 'string');
}

export const locationKey = (location?: Location) => location ? location.kind === 'space' ? 'space' : `planet:${location.name}` : '';
export const locationLabel = (location: Location, localize: (kind: string, name: string) => string) => location.kind === 'space' ? '太空' : localize('planet', location.name);

/** Group grades of the same work and device only at the same site.
 * Keep prototype names opaque, including colons in imported identifiers. */
export function productionGroup({id, location, mechanic: m}: MechanicEntry, merge: boolean) {
  return merge && m.recipe
    ? JSON.stringify(["recipe", locationKey(location), m.recipe.id, m.machine?.id])
    : String(id);
}

/** 列表与网络共享行筛选。地点切片只看设备所在地点，运输各端的地点另由流筛选匹配。 */
export function visibleRows(entries: MechanicEntry[], ids: number[] | null, location?: Location | null) {
  if (ids === null && !location) return entries;
  const selected = ids === null ? null : new Set(ids);
  const place = location ? locationKey(location) : null;
  return entries.filter(row => (!selected || selected.has(row.id)) &&
    (place === null || locationKey(row.location) === place));
}
