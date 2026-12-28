import type { FactoryId, ProjectDocument } from '../runtime/types';

/** The host derives natural sources from the planet and surface, then removes
 * explicit flows. The store invalidates installation changes separately. */
export function sameImplicitSources(before: ProjectDocument | null, after: ProjectDocument | null,
                                    factory: FactoryId | null): boolean {
  if (before === after || factory == null) return true;
  if (!before || !after || before.id !== after.id || before.context_id !== after.context_id) return false;
  if (before.factories === after.factories) return true;
  const a = before.factories.find(f => f.id === factory);
  const b = after.factories.find(f => f.id === factory);
  if (a === b) return true;
  if (!a || !b || a.settings?.planet !== b.settings?.planet || a.settings?.surface !== b.settings?.surface) return false;
  const left = a.external_inputs, right = b.external_inputs;
  if (left === right) return true;
  if (left.length !== right.length) return false;
  if (left.every((row, i) => row.flow === right[i].flow)) return true;
  // A reordered table can reuse every source. Compare complete wire values,
  // including quality and both temperature endpoints, never display labels.
  const flows = new Set(left.map(row => JSON.stringify(row.flow)));
  return right.every(row => flows.delete(JSON.stringify(row.flow)));
}
