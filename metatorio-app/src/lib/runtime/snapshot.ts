import type { DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument } from './types';

/** 复用未变化的 JSON 分支且不修改已发布的旧快照。
 * `next` 必须是新收到的独立 IPC 响应对象，仅对该响应做结构共享协调。
 */
export function reconcileSnapshot<T>(previous: T | null, next: T): T {
  if (Object.is(previous, next)) return next;
  if (!previous || !next || typeof previous !== 'object' || typeof next !== 'object'
      || Array.isArray(previous) !== Array.isArray(next)) return next;
  const before = previous as Record<string, unknown>;
  const after = next as Record<string, unknown>;
  const keys = Object.keys(after);
  let equal = keys.length === Object.keys(before).length;
  for (const key of keys) {
    if (!Object.hasOwn(before, key)) { equal = false; continue; }
    const old = before[key];
    const shared = reconcileSnapshot(old, after[key]);
    if (!Object.is(old, shared)) equal = false;
    after[key] = shared;
  }
  return equal ? previous : next;
}

/** A reply is valid only for the last document actually accepted. A newer
 * notification or command receipt does not establish a patch base. Returning
 * undefined requests an authoritative full copy, without applying any edit. */
export function mergeDocument(previous: AppDocument | null, base: number | null,
                              { revision, update }: DocumentSync): AppDocument | undefined {
  if (!update || !Number.isSafeInteger(revision) || revision < 0 || (base != null && revision < base)) return;
  if (update.kind === 'full') {
    if (!Array.isArray(update.document?.projects)) return;
    return reconcileSnapshot<AppDocument>(previous, update.document);
  }
  if (!previous || base == null || update.base !== base) return;
  if (update.kind === 'current') return base === revision ? previous : undefined;
  if (update.kind === 'revision-only') return base < revision ? previous : undefined;
  if (update.kind !== 'factory-row' && update.kind !== 'universe-row') return;
  if (!update.entry || revision === base || !Number.isSafeInteger(update.index) || update.index < 0) return;
  const i = previous.projects.findIndex(p => p.id === update.project);
  if (i < 0) return;
  const projects = previous.projects.slice();
  const project = projects[i];
  const index = update.index;
  if (update.kind === 'factory-row') {
    const factories = project.factories.slice();
    const j = factories.findIndex(f => f.id === update.factory);
    const before = factories[j]?.mechanics[index];
    if (!before || before.id !== update.entry.id) return;
    const mechanics = factories[j].mechanics.slice();
    mechanics[index] = reconcileSnapshot(before, update.entry);
    factories[j] = { ...factories[j], mechanics };
    projects[i] = { ...project, factories };
  } else {
    const universes = project.universes?.slice();
    if (!universes) return;
    const j = universes.findIndex(u => u.id === update.universe);
    const before = universes[j]?.mechanics[index];
    if (!before || before.id !== update.entry.id) return;
    const mechanics = universes[j].mechanics.slice();
    mechanics[index] = reconcileSnapshot(before, update.entry);
    universes[j] = { ...universes[j], mechanics };
    projects[i] = { ...project, universes };
  }
  return { ...previous, projects };
}
