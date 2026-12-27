import type { DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument, DualVar, FactoryDocument, LocatedDualVar, UniverseDocument } from './types';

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

type TableUpdate = Extract<DocumentSync['update'], {kind: 'factory-table' | 'universe-table'}>;

// Check the wire envelope, including the coordinate type. The Rust catalog
// owns flow semantics. Unresolved legacy rows must remain visible.
function hasFlow(value: DualVar | LocatedDualVar, located: boolean): boolean {
  if (typeof value === 'string') return !located && value.length > 0;
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  if (!('location' in value)) return !located && !('flow' in value) && Object.keys(value).length === 1;
  const at = value.location;
  return located && !!at && (at.kind === 'space' || (at.kind === 'planet' && typeof at.name === 'string'))
    && hasFlow(value.flow, false);
}

type Lists = Pick<FactoryDocument | UniverseDocument, 'targets' | 'external_inputs' | 'target_expressions'>;
type ListRow = Lists[keyof Lists][number];

// Use stable IDs as a fast path for moved rows. Fall back to positional
// matching on duplicates or new IDs, never dropping the multiplicity check.
function align(before: ListRow[], rows: ListRow[]): ListRow[] {
  const moved = new Map<number, ListRow>();
  for (let i = 0; i < before.length; i++) {
    const row = before[i];
    if (row.id === rows[i].id) continue;
    if (moved.has(row.id)) return before;
    moved.set(row.id, row);
  }
  if (!moved.size) return before;
  const ordered = before.slice();
  for (let i = 0; i < rows.length; i++) {
    const id = rows[i].id;
    if (id === before[i].id) continue;
    const old = moved.get(id);
    if (!old) return before;
    moved.delete(id);
    ordered[i] = old;
  }
  return ordered;
}

// A table may keep a solve stamp only for a permutation. Compare changed
// positions as a multiset (legacy IDs repeat). A term can move within its
// expression, never between expressions. JSON here is the received wire
// representation, not a second interpretation of prototype identities.
function sameMembers(before: readonly object[], after: readonly object[]): boolean {
  const delta = new Map<string, number>();
  function count(row: object, n: number) {
    const key = 'terms' in row && Array.isArray(row.terms)
      ? JSON.stringify({...row, terms: row.terms.map(t => JSON.stringify(t)).sort()})
      : JSON.stringify(row);
    const total = (delta.get(key) ?? 0) + n;
    if (total === 0) delta.delete(key);
    else delta.set(key, total);
  }
  for (let i = 0; i < before.length; i++) {
    if (before[i] === after[i]) continue;
    count(before[i], 1);
    count(after[i], -1);
  }
  return delta.size === 0;
}

function writeTable<T extends FactoryDocument | UniverseDocument>(
  before: T, update: TableUpdate, versions: DocumentSync['solve_generations']
): T | undefined {
  const {table} = update;
  if (!table || typeof table !== 'object' || Object.keys(table).length !== 1) return;
  const located = update.kind === 'universe-table';
  const stamps = located ? versions?.universes : versions?.factories;
  if (!Array.isArray(stamps)) return;
  const stamp = stamps.find(row => row?.[0] === update.project && row[1] === before.id)?.[2];
  if (stamp === undefined || !validIndex(stamp)) return;
  const orderOnly = stamp <= update.base;
  function install<K extends keyof Lists>(key: K, list: Lists[K]) {
    const old = before[key];
    if (orderOnly && old.length !== list.length) return;
    const aligned = orderOnly ? align(old, list) : old;
    const replacement = reconcileSnapshot<ListRow[]>(aligned, list);
    if (old === replacement) return before;
    if (orderOnly && replacement !== aligned && !sameMembers(aligned, replacement)) return;
    return { ...before, [key]: replacement };
  }
  if ('targets' in table && Array.isArray(table.targets) && table.targets.every(
    r => r && validIndex(r.id) && hasFlow(r.flow, located) && Number.isFinite(r.amount)
  )) return install('targets', table.targets);
  if ('external_inputs' in table && Array.isArray(table.external_inputs) && table.external_inputs.every(
    r => r && validIndex(r.id) && hasFlow(r.flow, located) && Number.isFinite(r.penalty)
  )) return install('external_inputs', table.external_inputs);
  if ('target_expressions' in table && Array.isArray(table.target_expressions) && table.target_expressions.every(
    r => r && validIndex(r.id) && Number.isFinite(r.constant) && Array.isArray(r.terms) && r.terms.every(
      t => t && validIndex(t.id) && hasFlow(t.flow, located) && Number.isFinite(t.coefficient)
    )
  )) return install('target_expressions', table.target_expressions);
}

/** A reply is valid only for the last document actually accepted. A newer
 * notification or command receipt does not establish a patch base. Returning
 * undefined requests an authoritative full copy, without applying any edit. */
export function mergeDocument(previous: AppDocument | null, base: number | null,
                              { revision, update, solve_generations }: DocumentSync): AppDocument | undefined {
  if (!update || !Number.isSafeInteger(revision) || revision < 0 || (base != null && revision < base)) return;
  if (update.kind === 'full') {
    if (!Array.isArray(update.document?.projects)) return;
    return reconcileSnapshot<AppDocument>(previous, update.document);
  }
  if (!previous || base == null || update.base !== base) return;
  if (update.kind === 'current') return base === revision ? previous : undefined;
  if (update.kind === 'revision-only') return base < revision ? previous : undefined;
  if (revision === base || !validIndex(update.project)) return;
  const i = previous.projects.findIndex(p => p.id === update.project);
  if (i < 0) return;
  const projects = previous.projects.slice();
  const project = projects[i];
  if (update.kind === 'scalar' || update.kind === 'factory-table' || update.kind === 'universe-table') {
    const scope = update.kind === 'scalar' ? update.scope : update;
    if (!scope || typeof scope !== 'object' || ('factory' in scope) === ('universe' in scope)) return;
    const key = 'factory' in scope ? 'factories' : 'universes';
    if (update.kind !== 'scalar' && (update.kind === 'factory-table') !== (key === 'factories')) return;
    const owner = 'factory' in scope ? scope.factory : scope.universe;
    if (owner === undefined || !validIndex(owner)) return;
    const tables = project[key];
    if (!tables) return;
    const j = tables.findIndex(table => table.id === owner);
    if (j < 0) return;
    const replacement = update.kind === 'scalar'
      ? writeScalar(tables[j], update)
      : writeTable(tables[j], update, solve_generations);
    if (!replacement) return;
    if (replacement === tables[j]) return previous;
    const changed = tables.slice();
    changed[j] = replacement;
    projects[i] = { ...project, [key]: changed };
    return { ...previous, projects };
  }
  if (update.kind !== 'factory-row' && update.kind !== 'universe-row') return;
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
