import type { DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument, FactoryDocument, UniverseDocument } from './types';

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

type Scalar = Extract<DocumentSync['update'], {kind: 'scalar'}>;
const validIndex = (n: number) => Number.isSafeInteger(n) && n >= 0;

// IDs alone cannot address duplicate legacy entries. Check both coordinates
// before copying the changed list. Never copy or walk the production rows.
function writeScalar<T extends FactoryDocument | UniverseDocument>(
  before: T, { cell, value }: Scalar
): T | undefined {
  if (!Number.isFinite(value) || !cell || !validIndex(cell.index) || !validIndex(cell.id)) return;
  const { index, id } = cell;
  if (cell.kind === 'amount') {
    const row = before.targets?.[index];
    if (row?.id !== id) return;
    if (Object.is(value, row.amount)) return before;
    const targets = before.targets.slice();
    targets[index] = { ...row, amount: value };
    return { ...before, targets };
  }
  if (cell.kind === 'penalty') {
    const row = before.external_inputs?.[index];
    if (row?.id !== id) return;
    if (Object.is(value, row.penalty)) return before;
    const external_inputs = before.external_inputs.slice();
    external_inputs[index] = { ...row, penalty: value };
    return { ...before, external_inputs };
  }
  const row = before.target_expressions?.[index];
  if (row?.id !== id) return;
  const expression = { ...row };
  if (cell.kind === 'constant') {
    if (Object.is(value, row.constant)) return before;
    expression.constant = value;
  } else if (cell.kind === 'coefficient') {
    if (!validIndex(cell.term_index) || !validIndex(cell.term)) return;
    const term = row.terms?.[cell.term_index];
    if (term?.id !== cell.term) return;
    if (Object.is(value, term.coefficient)) return before;
    expression.terms = row.terms.slice();
    expression.terms[cell.term_index] = { ...term, coefficient: value };
  } else return;
  const target_expressions = before.target_expressions.slice();
  target_expressions[index] = expression;
  return { ...before, target_expressions };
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
  if (revision === base || !validIndex(update.project)) return;
  if (update.kind !== 'scalar' && update.kind !== 'factory-row' && update.kind !== 'universe-row') return;
  const i = previous.projects.findIndex(p => p.id === update.project);
  if (i < 0) return;
  const projects = previous.projects.slice();
  const project = projects[i];
  if (update.kind === 'scalar') {
    const { scope } = update;
    if (!scope || (scope.factory === undefined) === (scope.universe === undefined)) return;
    const key = scope.factory === undefined ? 'universes' : 'factories';
    const owner = scope.factory ?? scope.universe;
    if (owner === undefined || !validIndex(owner)) return;
    const tables = project[key];
    if (!tables) return;
    const j = tables.findIndex(table => table.id === owner);
    if (j < 0) return;
    const replacement = writeScalar(tables[j], update);
    if (!replacement) return;
    if (replacement === tables[j]) return previous;
    const changed = tables.slice();
    changed[j] = replacement;
    projects[i] = { ...project, [key]: changed };
    return { ...previous, projects };
  }
  const index = update.index;
  if (!update.entry || !validIndex(index)) return;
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
