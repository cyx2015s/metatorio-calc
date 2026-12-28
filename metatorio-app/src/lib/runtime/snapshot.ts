import type { DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument, DualVar, FactoryDocument, LocatedDualVar, UniverseDocument } from './types';

// Only these lists have a World identity. An ID belongs to one parent and
// one table. Plugin data, budget definitions and settings remain plain JSON.
type ListsById = ReadonlyMap<string, ListsById>;
const leaf: ListsById = new Map();
const expressionRows: ListsById = new Map([['terms', leaf]]);
const scopeRows: ListsById = new Map([
  ['mechanics', leaf], ['targets', leaf], ['external_inputs', leaf], ['target_expressions', expressionRows],
]);
const documentRows: ListsById = new Map([
  ['projects', new Map([['factories', scopeRows], ['universes', scopeRows]])],
]);

// Moving a factory or removing a sibling must preserve unchanged references
// such as its budgets. A matching ID only selects the object to compare.
// Numerical freshness still comes from the host's solve stamps.
function reconcileRows<T extends Sibling>(before: T[], rows: T[], children: ListsById): T[] {
  if (before === rows) return before;
  let equal = before.length === rows.length;
  let index: Map<number, T> | undefined;
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    if (!row) return rows; // rejected by uniqueIds
    let old: T | undefined = before[i];
    if (old?.id !== row.id) {
      equal = false;
      if (!index) {
        index = new Map();
        for (const entry of before) index.set(entry.id, entry);
      }
      old = index.get(row.id);
    }
    if (!old) { equal = false; continue; }
    rows[i] = reconcileSnapshot(old, row, children.size ? children : undefined);
    if (rows[i] !== old) equal = false;
  }
  return equal ? before : rows;
}

/** 复用未变化的 JSON 分支且不修改已发布的旧快照。
 * `next` 必须是新收到的独立 IPC 响应对象，仅对该响应做结构共享协调。
 */
export function reconcileSnapshot<T>(previous: T | null, next: T, children?: ListsById): T {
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
    const keyed = children?.get(key);
    const shared = keyed && Array.isArray(old) && Array.isArray(after[key])
      ? reconcileRows(old, after[key], keyed)
      : reconcileSnapshot(old, after[key]);
    if (!Object.is(old, shared)) equal = false;
    after[key] = shared;
  }
  return equal ? previous : next;
}

type Scalar = Extract<DocumentSync['update'], {kind: 'scalar'}>;
const validIndex = (n: number) => Number.isSafeInteger(n) && n >= 0;

// Require the stable ID to still occupy the transmitted position. Never
// copy or walk the production rows for a scalar update.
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

type Sibling = { id: number; terms?: Sibling[] };

// The Runtime repairs ambiguous file IDs before publication. Validate the
// wire reply per parent and per table. Never remap IDs locally: commands
// and guards must address exactly the World that produced this snapshot.
function uniqueIds(rows: readonly Sibling[]): boolean {
  if (!Array.isArray(rows)) return false;
  const seen = rows.length > 1 ? new Set<number>() : null;
  for (const row of rows) {
    if (!row || !validIndex(row.id) || seen?.has(row.id)) return false;
    seen?.add(row.id);
    if (row.terms !== undefined && !uniqueIds(row.terms)) return false;
  }
  return true;
}

type Owner = FactoryDocument | UniverseDocument;

function validScopes(scopes?: Owner[], previous?: Owner[]): boolean {
  if (scopes === previous || scopes === undefined) return true;
  if (!uniqueIds(scopes)) return false;
  return scopes.every((scope, i) => {
    const prior = previous?.[i];
    return scope === prior ||
      (scope.mechanics === prior?.mechanics || uniqueIds(scope.mechanics)) &&
      (scope.targets === prior?.targets || uniqueIds(scope.targets)) &&
      (scope.external_inputs === prior?.external_inputs || uniqueIds(scope.external_inputs)) &&
      (scope.target_expressions === prior?.target_expressions || uniqueIds(scope.target_expressions));
  });
}

// Match the incoming order with the original objects, only within the same
// parent. Reconciliation can then verify every field by reference, without
// serializing whole expressions or sorting their terms.
function align<T extends Sibling>(before: T[], rows: T[]): T[] | undefined {
  if (before.length !== rows.length) return;
  let moved: Map<number, T> | undefined;
  for (let i = 0; i < before.length; i++) {
    const old = before[i];
    if (old.id !== rows[i].id) (moved ??= new Map()).set(old.id, old);
  }
  let ordered = before;
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    const old = row.id === before[i].id ? before[i] : moved?.get(row.id);
    if (!old) return;
    let member = old;
    if (old.terms && row.terms) {
      const terms = align(old.terms, row.terms);
      if (!terms) return;
      if (terms !== old.terms) member = {...old, terms};
    }
    if (member !== before[i]) {
      if (ordered === before) ordered = before.slice();
      ordered[i] = member;
    }
  }
  return ordered;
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
    if (!uniqueIds(list)) return;
    const aligned = orderOnly ? align<ListRow>(old, list) : old;
    if (!aligned) return;
    const replacement = reconcileRows<ListRow>(aligned, list, key === 'target_expressions' ? expressionRows : leaf);
    if (orderOnly && replacement !== aligned) return;
    if (old === replacement) return before;
    return { ...before, [key]: replacement };
  }
  if ('targets' in table && Array.isArray(table.targets) && table.targets.every(
    r => r && hasFlow(r.flow, located) && Number.isFinite(r.amount)
  )) return install('targets', table.targets);
  if ('external_inputs' in table && Array.isArray(table.external_inputs) && table.external_inputs.every(
    r => r && hasFlow(r.flow, located) && Number.isFinite(r.penalty)
  )) return install('external_inputs', table.external_inputs);
  if ('target_expressions' in table && Array.isArray(table.target_expressions) && table.target_expressions.every(
    r => r && Number.isFinite(r.constant) && Array.isArray(r.terms) && r.terms.every(
      t => t && hasFlow(t.flow, located) && Number.isFinite(t.coefficient)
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
    const shared = reconcileSnapshot<AppDocument>(previous, update.document, documentRows);
    if (shared === previous) return shared;
    if (!uniqueIds(shared.projects)) return;
    for (const [i, project] of shared.projects.entries()) {
      const prior = previous?.projects[i];
      if (!validScopes(project.factories, prior?.factories) ||
          !validScopes(project.universes, prior?.universes)) return;
    }
    return shared;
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
