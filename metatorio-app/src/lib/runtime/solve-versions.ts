import type { AnalysisScope, DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument } from './types';
type Version = { key: string; since: number };
export type ScopeVersions = Map<string, Version>;

/** Opaque map key. Keep addresses typed everywhere else. */
export function scopeKey(project: number, target: AnalysisScope): string {
  return target.factory !== undefined
    ? `${project}:f:${target.factory}` : `${project}:u:${target.universe}`;
}

function validTarget(target: AnalysisScope): boolean {
  return !!target && ((target.factory === undefined && Number.isSafeInteger(target.universe))
    || (target.universe === undefined && Number.isSafeInteger(target.factory)));
}

/** The World publishes one stamp for every live scope. No input scanning
 * or inference from row contents, events or the displayed result. */
export function solveVersions(document: AppDocument, reply: DocumentSync, old: ScopeVersions) {
  if (!reply.session || !Array.isArray(reply.solve_generations)) return;
  const next: ScopeVersions = new Map();
  let changed = false;
  for (const row of reply.solve_generations) {
    if (!Array.isArray(row) || row.length !== 3) return;
    const [project, target, since] = row;
    if (!Number.isSafeInteger(project) || !validTarget(target) || !Number.isSafeInteger(since)
        || since < 0 || since > reply.revision) return;
    const id = scopeKey(project, target);
    if (next.has(id)) return;
    const key = `${reply.session}:${since}`;
    const previous = old.get(id);
    if (previous?.key === key) next.set(id, previous);
    else {
      changed = true;
      next.set(id, {key, since});
    }
  }
  let count = 0;
  for (const p of document.projects) {
    for (const {id} of p.factories) {
      if (!next.has(scopeKey(p.id, {factory:id}))) return;
      count++;
    }
    for (const {id} of p.universes ?? []) {
      if (!next.has(scopeKey(p.id, {universe:id}))) return;
      count++;
    }
  }
  if (count !== next.size) return;
  const update = reply.update;
  // A scalar edit changes the inputs, including an A → B → A interval.
  if (update?.kind === 'scalar') {
    const stamp = next.get(scopeKey(update.project, update.scope));
    if (!stamp || stamp.since <= update.base) return;
  }
  // Reordering independent rows can keep the existing solution.
  if (update?.kind === 'factory-table' || update?.kind === 'universe-table') {
    const target = update?.kind === 'factory-table' ? {factory:update.factory} : {universe:update.universe};
    const key = scopeKey(update.project, target);
    const stamp = next.get(key);
    if (!stamp || (stamp.since <= update.base && stamp !== old.get(key))) return;
  }
  return changed || old.size !== next.size ? next : old;
}
