import type { DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument } from './types';
type Version = { key: string; since: number };
export type ScopeVersions = Map<string, Version>;

/** The World publishes stamps for every live scope. Do not infer missing
 * generations from local document contents or the last observed event. */
export function solveVersions(document: AppDocument, reply: DocumentSync,
                              factories: ScopeVersions, universes: ScopeVersions) {
  if (!reply.session) return;
  function read(kind: 'factories' | 'universes', old: ScopeVersions) {
    const rows = reply.solve_generations?.[kind];
    if (!Array.isArray(rows)) return;
    const next: ScopeVersions = new Map();
    let changed = false;
    for (const row of rows) {
      if (!Array.isArray(row) || row.length !== 3 || !row.every(Number.isSafeInteger)) return;
      const [project, scope, since] = row;
      const id = `${project}:${scope}`;
      if (since < 0 || since > reply.revision || next.has(id)) return;
      const key = `${reply.session}:${since}`;
      const previous = old.get(id);
      if (previous?.key === key) next.set(id, previous);
      else {
        changed = true;
        next.set(id, {key, since});
      }
    }
    let count = 0;
    for (const project of document.projects) {
      for (const scope of project[kind] ?? []) {
        if (!next.has(`${project.id}:${scope.id}`)) return;
        count++;
      }
    }
    if (count !== next.size) return;
    return changed || next.size !== old.size ? next : old;
  }
  const f = read('factories', factories);
  const u = read('universes', universes);
  if (!f || !u) return;
  // A scalar always changes the numerical input, even for an A → B → A
  // interval. Never keep a solved result under a missing or old stamp.
  if (reply.update?.kind === 'scalar') {
    const { project, scope, base } = reply.update;
    const stamp = scope.factory === undefined
      ? u.get(`${project}:${scope.universe}`)
      : f.get(`${project}:${scope.factory}`);
    if (!stamp || stamp.since <= base) return;
  }
  // Reordering independent rows may keep an existing solution. Edits
  // that change prices, flow identities or sums must advance its stamp.
  const update = reply.update;
  if (update?.kind === 'factory-table' || update?.kind === 'universe-table') {
    const local = update.kind === 'factory-table';
    const key = `${update.project}:${local ? update.factory : update.universe}`;
    const stamp = (local ? f : u).get(key);
    if (!stamp || (stamp.since <= update.base && stamp !== (local ? factories : universes).get(key))) return;
  }
  return { factories: f, universes: u };
}
