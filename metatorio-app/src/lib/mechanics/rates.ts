import type { MechanicEntry, MechanicSolution } from '../runtime/types';
import { balanceKey } from '../flow-key.ts';
import { expandedFlow, type ExpandedFlow, type RowPreview } from '../mechanic-filter.ts';

/** Use physical ports for the card, filter, graph and equipment summary.
 * A return replaces the net coefficient at the activity site, including
 * exact returns absent from the net. Pollution is a signed indicator: the
 * fuel allocation adjusts net emissions, not an inventory of pollutants. */
export function physicalFlows({flows, returns}: RowPreview) {
  if (!flows || !returns?.length) return flows;
  const replaced = new Set<string>();
  const result: ExpandedFlow[] = [];
  for (const [resource, input, output] of returns) {
    const {flow} = resource;
    if (typeof flow === 'object' && flow.Pollution) continue;
    replaced.add(balanceKey(resource));
    result.push(expandedFlow(resource, input), expandedFlow(resource, output));
  }
  if (!replaced.size) return flows;
  for (const row of flows) {
    if (!replaced.has(balanceKey(row))) {
      result.push(row);
    }
  }
  return result;
}

export function mechanicLoads(rows: readonly MechanicSolution[]) {
  const loads = new Map<number, MechanicSolution>();
  for (const row of rows) loads.set(row.mechanic, row);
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
export function displayRates(preview: ExpandedFlow[], entry: MechanicEntry, load?: MechanicSolution | null) {
  if (!entry.enabled || !load?.fuel_draws?.length || load.amount == null || !(load.amount > 0)) return preview;
  const location = load.location ?? entry.location;
  const changes = new Map<string, ExpandedFlow>();
  for (const draw of load.fuel_draws) {
    for (const {resource, amount} of draw.emission_delta ?? []) {
      const key = balanceKey(resource);
      const prior = changes.get(key);
      if (prior) prior.amount = combine(prior.amount, amount ?? NaN);
      else changes.set(key, expandedFlow(resource, amount));
    }
  }
  if (!changes.size) return preview;

  const out: ExpandedFlow[] = [];
  for (const row of preview) {
    const key = balanceKey(row, location);
    const delta = changes.get(key);
    if (!delta) {
      out.push(row);
      continue;
    }
    changes.delete(key);
    const total = combine(row.amount * load.amount, delta.amount);
    if (total !== 0) out.push({ ...row, amount: total / load.amount });
  }
  // In particular, electric and burner emissions can cancel in the preview.
  for (const delta of changes.values()) {
    if (delta.amount !== 0) out.push({...delta, amount: delta.amount / load.amount});
  }
  return out;
}

/** A new solution must neither invalidate the physical preview cache nor
 * change which pages have been fetched. Share every untouched row. */
export function displayIndex(
  previews: ReadonlyMap<number, ExpandedFlow[]>,
  entries: readonly MechanicEntry[],
  loads?: ReadonlyMap<number, MechanicSolution>,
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
