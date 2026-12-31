import type { AnalysisScope, DocumentSync_Serialize as DocumentSync } from './bindings';
import type { AppDocument, DualVar, Location, ProductionTable } from './types';
import { sameScope, validScope } from './scope.ts';

// Only these lists have a World identity. An ID belongs to one parent and
// one table. Plugin data, budget definitions and settings remain plain JSON.
type ListsById = ReadonlyMap<string, ListsById>;
const leaf: ListsById = new Map();
const expressionRows: ListsById = new Map([['terms', leaf]]);
const scopeRows: ListsById = new Map([
  ['mechanics', leaf], ['targets', leaf], ['external_inputs', leaf], ['target_expressions', expressionRows],
]);
const documentRows: ListsById = new Map([
  ['projects', new Map([['scopes', scopeRows]])],
]);

// A scope is the only composite sibling ID. Index it by value on reorder,
// while keeping the much larger lists of production rows numeric.
type RowId = number | AnalysisScope;
const rowKey = (id: RowId) => typeof id === 'number' ? id : JSON.stringify(id);
const sameId = (a: RowId, b: RowId) => a === b ||
  (typeof a !== 'number' && typeof b !== 'number' && sameScope(a, b));

// Moving a factory or removing a sibling must preserve unchanged references
// such as its budgets. A matching ID only selects the object to compare.
// Numerical freshness still comes from the host's solve stamps.
function reconcileRows<T extends {id: RowId}>(before: T[], rows: T[], children: ListsById): T[] {
  if (before === rows) return before;
  let equal = before.length === rows.length;
  let index: Map<number | string, T> | undefined;
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    if (!row) return rows; // rejected by uniqueIds
    let old: T | undefined = before[i];
    if (!old || !sameId(old.id, row.id)) {
      equal = false;
      if (!index) {
        index = new Map();
        for (const entry of before) index.set(rowKey(entry.id), entry);
      }
      old = index.get(rowKey(row.id));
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
function writeScalar(before: ProductionTable, { cell, value }: Scalar): ProductionTable | undefined {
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

type TableUpdate = Extract<DocumentSync['update'], {kind: 'table'}>;
type Lists = Pick<ProductionTable, 'targets' | 'external_inputs' | 'target_expressions'>;
type ListRow = Lists[keyof Lists][number];

type Sibling = { id: number; terms?: Sibling[] };

// The Runtime repairs ambiguous file IDs before publication. Validate the
// wire reply per parent and per table. Never remap IDs locally: commands
// and guards must address exactly the World that produced this snapshot.
function uniqueIds<T extends Sibling>(rows: readonly T[], valid?: (row: T) => boolean): boolean {
  if (!Array.isArray(rows)) return false;
  const seen = rows.length > 1 ? new Set<number>() : null;
  for (const row of rows) {
    if (!row || !validIndex(row.id) || seen?.has(row.id) || (valid && !valid(row))) return false;
    seen?.add(row.id);
  }
  return true;
}

function validSite(entry: {location?: Location}, located: boolean) {
  if (!entry || typeof entry !== 'object') return false;
  const at = entry.location;
  if (!located) return !('location' in entry);
  return !!at && (at.kind === 'space' || (at.kind === 'planet' && typeof at.name === 'string'));
}

// Full frames and single-list replies have the same flat coordinates.
// Check the envelope only. Unknown prototypes must remain editable.
function validFlow(row: {flow: DualVar; location?: Location}, located: boolean): boolean {
  if (!validSite(row, located)) return false;
  const {flow} = row;
  if (typeof flow === 'string') return flow.length > 0;
  return !!flow && typeof flow === 'object' && !Array.isArray(flow)
    && !('location' in flow) && !('flow' in flow) && Object.keys(flow).length === 1;
}

function validTargets(rows: Lists['targets'], located: boolean) {
  return uniqueIds(rows, row => validFlow(row, located) && Number.isFinite(row.amount));
}

function validInputs(rows: Lists['external_inputs'], located: boolean) {
  return uniqueIds(rows, row => validFlow(row, located) && Number.isFinite(row.penalty));
}

function validExpressions(rows: Lists['target_expressions'], located: boolean) {
  return uniqueIds(rows, row => Number.isFinite(row.constant) &&
    uniqueIds(row.terms, term => validFlow(term, located) && Number.isFinite(term.coefficient)));
}

function validScopes(scopes: ProductionTable[], previous?: ProductionTable[]): boolean {
  if (!Array.isArray(scopes)) return false;
  if (scopes === previous) return true;
  const seen = new Set<string>();
  let moved: Map<AnalysisScope, ProductionTable> | undefined;
  return scopes.every((scope, i) => {
    if (!scope || !validScope(scope.id)) return false;
    const key = JSON.stringify(scope.id);
    if (seen.has(key)) return false;
    seen.add(key);
    const located = scope.id.universe != null;
    // Reconciliation already shared equal IDs, including across a move.
    let prior = previous?.[i];
    if (previous && prior?.id !== scope.id) {
      moved ??= new Map(previous.map(table => [table.id, table]));
      prior = moved.get(scope.id);
    }
    return scope === prior ||
      ((prior && scope.mechanics === prior.mechanics) || uniqueIds(scope.mechanics, row => validSite(row, located))) &&
      ((prior && scope.targets === prior.targets) || validTargets(scope.targets, located)) &&
      ((prior && scope.external_inputs === prior.external_inputs) || validInputs(scope.external_inputs, located)) &&
      ((prior && scope.target_expressions === prior.target_expressions) || validExpressions(scope.target_expressions, located));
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

function writeTable(
  before: ProductionTable, update: TableUpdate, versions: DocumentSync['solve_generations']
): ProductionTable | undefined {
  const {table} = update;
  if (!table || typeof table !== 'object' || Object.keys(table).length !== 1) return;
  const located = before.id.universe != null;
  if (!Array.isArray(versions)) return;
  const stamp = versions.find(row => row?.[0] === update.project &&
    sameScope(row[1], update.scope))?.[2];
  if (stamp === undefined || !validIndex(stamp)) return;
  const orderOnly = stamp <= update.base;
  function install<K extends keyof Lists>(key: K, list: Lists[K]) {
    const old = before[key];
    const aligned = orderOnly ? align<ListRow>(old, list) : old;
    if (!aligned) return;
    const replacement = reconcileRows<ListRow>(aligned, list, key === 'target_expressions' ? expressionRows : leaf);
    if (orderOnly && replacement !== aligned) return;
    if (old === replacement) return before;
    return { ...before, [key]: replacement };
  }
  if (table.targets && validTargets(table.targets, located)) return install('targets', table.targets);
  if (table.external_inputs && validInputs(table.external_inputs, located)) return install('external_inputs', table.external_inputs);
  if (table.target_expressions && validExpressions(table.target_expressions, located)) {
    return install('target_expressions', table.target_expressions);
  }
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
      if (!validScopes(project.scopes, prior?.scopes)) return;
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
  if (update.kind === 'scalar' || update.kind === 'row' || update.kind === 'table') {
    const {scope} = update;
    if (!validScope(scope)) return;
    const tables = project.scopes;
    const j = tables.findIndex(table => sameScope(table.id, scope));
    if (j < 0) return;
    let replacement: ProductionTable | undefined;
    if (update.kind === 'row') {
      const {index, entry} = update;
      if (!entry || !validIndex(index) || !validSite(entry, scope.universe != null)) return;
      const previousRow = tables[j].mechanics[index];
      if (!previousRow || entry.id !== previousRow.id) return;
      const mechanics = tables[j].mechanics.slice();
      mechanics[index] = reconcileSnapshot(previousRow, entry);
      replacement = {...tables[j], mechanics};
    } else {
      replacement = update.kind === 'scalar'
        ? writeScalar(tables[j], update)
        : writeTable(tables[j], update, solve_generations);
    }
    if (!replacement) return;
    if (replacement === tables[j]) return previous;
    const changed = tables.slice();
    changed[j] = replacement;
    projects[i] = { ...project, scopes: changed };
    return { ...previous, projects };
  }
}
