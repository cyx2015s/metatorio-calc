import type { LocatedMechanicSolution, MechanicEntry, MechanicSolution } from '../runtime/types';
import type { ExpandedFlow } from '../mechanic-filter';
import { locationKey } from './located.ts';

export type MechanicLoad = {
  amount: number;
  cost: number;
  fuel_draws?: MechanicSolution['fuel_draws'];
};

export function mechanicLoads(rows: readonly (MechanicSolution | LocatedMechanicSolution)[]) {
  const loads = new Map<number, MechanicLoad>();
  for (const { mechanic, amount, cost, fuel_draws } of rows) {
    loads.set(mechanic, { amount: amount ?? NaN, cost: cost ?? NaN, fuel_draws });
  }
  return loads;
}

// 3 * 0.2 - 0.6 must not introduce a tiny edge in the opposite direction.
// Only discard roundoff on cancellation, never a small rate on its own.
function combine(a: number, b: number) {
  const total = a + b;
  return Math.abs(total) <= Number.EPSILON * Math.max(Math.abs(a), Math.abs(b)) ? 0 : total;
}

/** Unit preview plus the effect of this particular solution's fuel mix.
 * The receipt already includes the load. Apply it once to the total, then
 * return unit rates for the existing card, filter and graph renderers. */
export function displayRates(preview: ExpandedFlow[], entry: MechanicEntry, load?: MechanicLoad | null) {
  if (!entry.enabled || !load?.fuel_draws?.length || !(load.amount > 0)) return preview;
  const changes = new Map<string, number>();
  for (const draw of load.fuel_draws) {
    for (const [name, delta] of draw.emission_delta ?? []) {
      changes.set(name, combine(changes.get(name) ?? 0, delta ?? NaN));
    }
  }
  if (!changes.size) return preview;

  const out: ExpandedFlow[] = [];
  for (const row of preview) {
    const name = typeof row.flow === 'object' ? row.flow.Pollution?.name : undefined;
    const delta = name === undefined ? undefined : changes.get(name);
    if (name === undefined || delta === undefined ||
        locationKey(row.location ?? entry.location) !== locationKey(entry.location)) {
      out.push(row);
      continue;
    }
    changes.delete(name);
    const total = combine(row.amount * load.amount, delta);
    if (total !== 0) out.push({ ...row, amount: total / load.amount });
  }
  // In particular, electric and burner emissions can cancel in the preview.
  for (const [name, delta] of changes) {
    if (delta !== 0) out.push({
      location: entry.location, flow: { Pollution: { name } }, amount: delta / load.amount,
    });
  }
  return out;
}

/** A new solution must neither invalidate the physical preview cache nor
 * change which pages have been fetched. Share every untouched row. */
export function displayIndex(
  previews: ReadonlyMap<number, ExpandedFlow[]>,
  entries: readonly MechanicEntry[],
  loads?: ReadonlyMap<number, MechanicLoad>,
) {
  if (!loads?.size) return previews;
  let changed: Map<number, ExpandedFlow[]> | undefined;
  for (const entry of entries) {
    const load = loads.get(entry.id);
    if (!load?.fuel_draws?.length) continue;
    const preview = previews.get(entry.id);
    if (!preview) continue;
    const rates = displayRates(preview, entry, load);
    if (rates !== preview) (changed ??= new Map(previews)).set(entry.id, rates);
  }
  return changed ?? previews;
}
