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
  if (f && u) return { factories: f, universes: u };
}
