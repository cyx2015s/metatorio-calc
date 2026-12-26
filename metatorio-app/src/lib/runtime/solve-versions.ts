import type { DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument } from './types';
import { factorySolveSignatures } from '../mechanics/factory-signature.ts';
import { universeSolveSignatures } from '../mechanics/universe-signature.ts';

type Version = { key: string; since: number };
export type ScopeVersions = Map<string, Version>;

/** Use generations from the same publication as the rows. An update can
 * skip several revisions or restore the original bytes after an undo. */
export function solveVersions(document: AppDocument, reply: DocumentSync,
                              factories: ScopeVersions, universes: ScopeVersions,
                              observedRevision = reply.revision) {
  function read(rows: [number, number, number][] | undefined, old: ScopeVersions,
                untracked: (document: AppDocument) => Map<string, string>) {
    const next: ScopeVersions = new Map();
    let changed = false;
    function add(id: string, key: string, since: number) {
      const previous = old.get(id);
      if (previous?.key === key) next.set(id, previous);
      else {
        changed = true;
        next.set(id, {key, since});
      }
    }
    if (rows) {
      for (const [project, scope, generation] of rows)
        add(`${project}:${scope}`, `${reply.session}:${generation}`, generation);
    } else {
      // A raw snapshot can have no usable cursor. A changed signature must
      // still respect a newer document notification. Reusing a previous key
      // above preserves the original lower bound of each unchanged sibling.
      const since = Math.max(observedRevision, reply.revision);
      for (const [id, signature] of untracked(document))
        add(id, `${reply.session}:raw:${signature}`, since);
    }
    return changed || next.size !== old.size ? next : old;
  }
  return {
    factories: read(reply.solve_generations?.factories, factories, factorySolveSignatures),
    universes: read(reply.solve_generations?.universes, universes, universeSolveSignatures),
  };
}
