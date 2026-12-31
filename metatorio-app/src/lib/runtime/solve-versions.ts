import type { FactoryId, DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument } from './types';
import { validScope, type ScopeAddress } from './scope.ts';
// A published table keeps its view across edits, including changes to the
// solve generation. Dropping it or replacing the session ends that lifetime.
export type ScopeOwner = ScopeAddress & { readonly session: string };
type Version = { owner: ScopeOwner; since: number };
export type ScopeVersions = Map<string, Version>;

/** Opaque map key. Keep addresses typed everywhere else. */
export function scopeKey(project: number, target: FactoryId): string {
  return JSON.stringify([project, target]);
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
    if (!Number.isSafeInteger(project) || !validScope(target) || !Number.isSafeInteger(since)
        || since < 0 || since > reply.revision) return;
    const id = scopeKey(project, target);
    if (next.has(id)) return;
    const previous = old.get(id);
    const owner = previous?.owner.session === reply.session ? previous.owner : {project, target, session:reply.session};
    if (previous?.owner === owner && previous.since === since) next.set(id, previous);
    else {
      changed = true;
      next.set(id, {owner, since});
    }
  }
  let count = 0;
  for (const p of document.projects) {
    for (const {id} of p.scopes) {
      if (!next.has(scopeKey(p.id, id))) return;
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
  if (update?.kind === 'table') {
    const key = scopeKey(update.project, update.scope);
    const stamp = next.get(key);
    if (!stamp || (stamp.since <= update.base && stamp !== old.get(key))) return;
  }
  return changed || old.size !== next.size ? next : old;
}
