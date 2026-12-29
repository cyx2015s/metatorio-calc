import type {
  FactoryDocument, LocatedDualVar, LocatedTarget, LocatedTargetExpression, LocatedTargetTerm,
  Location, MechanicEntry, UniverseDocument,
} from '../runtime/types';

export const locationKey = (location?: Location) => location ? location.kind === 'space' ? 'space' : `planet:${location.name}` : '';
export const locationLabel = (location: Location, localize: (kind: string, name: string) => string) => location.kind === 'space' ? '太空' : localize('planet', location.name);

/** Group grades of the same work and device only at the same site.
 * Keep prototype names opaque, including colons in imported identifiers. */
export function productionGroup({id, location, mechanic: m}: MechanicEntry, merge: boolean) {
  return merge && m.recipe
    ? JSON.stringify(["recipe", locationKey(location), m.recipe.id, m.machine?.id])
    : String(id);
}

/** 列表与网络共享行筛选。地点切片只看设备所在地点，运输各端的地点另由流筛选匹配。 */
export function visibleRows(entries: MechanicEntry[], ids: number[] | null, location?: Location | null) {
  if (ids === null && !location) return entries;
  const selected = ids === null ? null : new Set(ids);
  const place = location ? locationKey(location) : null;
  return entries.filter(row => (!selected || selected.has(row.id)) &&
    (place === null || locationKey(row.location) === place));
}

// Published rows and arrays are immutable. IPC reconciliation reuses their
// references across full and incremental replies. Key by those references
// so scopes and workspaces can reuse IDs without sharing a mutable row.
function projection<S extends object, V extends object>(build: (source: S) => V) {
  const cache = new WeakMap<S, V>();
  return (source: S): V => {
    let view = cache.get(source);
    if (!view) {
      view = build(source);
      cache.set(source, view);
    }
    return view;
  };
}

function table<S extends object, V extends object>(build: (row: S) => V) {
  const row = projection(build);
  return projection((rows: S[]) => rows.map(row));
}

function flowTable<T extends {flow: LocatedDualVar}>() {
  return table(({flow, ...row}: T) => ({...row, location: flow.location, flow: flow.flow}));
}

const inputs = flowTable<UniverseDocument['external_inputs'][number]>();
const targets = flowTable<LocatedTarget>();
const terms = flowTable<LocatedTargetTerm>();
const expressions = table((e: LocatedTargetExpression) => ({...e, terms: terms(e.terms)}));

export const universeView = projection((universe: UniverseDocument): FactoryDocument => ({
  id: universe.id,
  name: universe.name,
  mechanics: universe.mechanics,
  settings: {planet: null, surface: null, debug: false},
  external_inputs: inputs(universe.external_inputs ?? []),
  targets: targets(universe.targets),
  target_expressions: expressions(universe.target_expressions),
  strict_source: universe.strict_source,
  strict_sink: universe.strict_sink,
  budgets: universe.budgets,
}));
