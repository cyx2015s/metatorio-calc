import { untrack } from 'svelte';
import type { MechanicEntry } from '../runtime/types';
import { FLOW_PAGE_SIZE, matchesMechanic, type ExpandedFlow, type FlowFilter, type ReturnedFlows, type RowPreview } from '../mechanic-filter';
import { displayIndex } from './rates';
import type { MechanicSolutionMap } from './workspace';
import { normalizeSearch } from '../rich-text';
import { locationKey, locationLabel } from './located';
import { machineKind, mechanicKindLabels, mechanicPrimary } from './presentation';
import { addProcessTerms, matchesProcess, type ProcessIndex } from './processes';

export interface MechanicWorkspaceSource {
  project: number | null;
  factory: number | null;
  entries: MechanicEntry[];
  expanded: boolean;
  /** A view may request a full index even when the filter panel is closed. */
  needsAllFlows?: boolean;
  readonly solutions?: MechanicSolutionMap;
  environmentKey: string;
  scopeKey?: string;
  localize?: (kind: string, name: string) => string;
  readonly processes?: ProcessIndex;
}

function entrySearchParts(entry: MechanicEntry, localize: (kind: string, name: string) => string, processes?: ProcessIndex): string[] {
  const m = entry.mechanic;
  const parts: string[] = [m.type, mechanicKindLabels[m.type] ?? ''];
  const primary = mechanicPrimary(m, processes);
  if (m.process) {
    parts.push(primary.mode ?? "");
    const option = processes?.lookup(m.process);
    if (option && matchesProcess(option, m.machine)) addProcessTerms(parts, option, localize);
  }
  if (primary.name) {
    parts.push(primary.name, localize(primary.kind, primary.name));
  }
  if (primary.quality && (m.process || primary.quality !== 'normal')) {
    parts.push(primary.quality, localize('quality', primary.quality));
  }
  if (m.machine?.id && !m.process && primary.role !== 'machine') {
    const mk = machineKind(m.type);
    parts.push(m.machine.id, localize(mk, m.machine.id));
    if (m.machine.quality && m.machine.quality !== 'normal') {
      parts.push(m.machine.quality, localize('quality', m.machine.quality));
    }
  }
  if (m.fluid) parts.push(m.fluid, localize('fluid', m.fluid));
  if (m.tile) parts.push(m.tile, localize('tile', m.tile));
  if (m.accumulator?.id) parts.push(m.accumulator.id, localize('accumulator', m.accumulator.id));
  if (m.fuel) {
    if (m.fuel.kind === 'item') parts.push(m.fuel.item.id, localize('item', m.fuel.item.id));
    else parts.push(m.fuel.fluid, localize('fluid', m.fuel.fluid));
  }
  for (const mod of m.modules?.modules ?? []) {
    parts.push(mod.id, localize('module', mod.id));
  }
  for (const beacon of m.modules?.beacons ?? []) {
    parts.push(beacon.beacon.id, localize('beacon', beacon.beacon.id));
    for (const [mod] of beacon.modules) {
      parts.push(mod.id, localize('module', mod.id));
    }
  }
  if (entry.location) {
    parts.push(locationKey(entry.location), locationLabel(entry.location, localize));
    if (entry.location.kind === 'planet') parts.push(entry.location.name);
  }
  return parts;
}

const emptyIndex = {
  flows: new Map<number, ExpandedFlow[]>(),
  returns: new Map<number, ReturnedFlows>(),
};

/** Shared query and expansion state; the workspace owns its reactive lifecycle. */
export class MechanicWorkspaceState {
  private filters = $state<{input: FlowFilter | null; output: FlowFilter | null}>({input: null, output: null});
  textQuery = $state('');
  private previews = $state.raw(emptyIndex);
  // Gross rates are per unit at the row's own location, independent of its solved load.
  get returns(): ReadonlyMap<number, ReturnedFlows> { return this.previews.returns; }
  readonly index = $derived.by(() => {
    const { flows } = this.previews;
    if (!flows.size) return flows;
    const { entries, solutions } = this.source();
    return displayIndex(flows, entries, solutions);
  });
  failures = $state.raw<number[]>([]);
  noColumnCount = $state(0);
  completed = $state(0);
  retry = $state(0);
  private source: () => MechanicWorkspaceSource;
  private loadPreview: (entry: MechanicEntry) => Promise<RowPreview>;
  private previousScope = '';

  get input() { return this.filters.input; }
  set input(value: FlowFilter | null) { this.filters.input = value; }
  get output() { return this.filters.output; }
  set output(value: FlowFilter | null) { this.filters.output = value; }

  constructor(source: () => MechanicWorkspaceSource,
    load: (entry: MechanicEntry) => Promise<RowPreview>) {
    this.source = source;
    this.loadPreview = load;
  }

  syncScope() {
    const {project, factory, scopeKey} = this.source();
    const scope = scopeKey ?? `${project ?? 0}:${factory ?? 0}`;
    if (scope === this.previousScope) return;
    this.previousScope = scope;
    untrack(() => { this.clearFilters(); this.resetIndex(); });
  }

  private resetIndex() {
    this.previews = emptyIndex;
    this.failures = [];
    this.noColumnCount = 0;
    this.completed = 0;
  }

  /** Called by a host effect; its cleanup prevents stale batches from publishing. */
  loadIndex() {
    const {project, factory, entries, expanded, needsAllFlows, environmentKey} = this.source();
    if ((!expanded && !this.flowFilterActive && !needsAllFlows) || project === null || factory === null) return;
    void environmentKey;
    void this.retry;
    // A reactive entry per row made every page rebuild the entire graph
    // and re-evaluate every filter. Publish progress per page, but expose
    // only a completed index from this particular immutable document.
    this.resetIndex();
    if (!entries.length) return;
    const flows = new Map<number, ExpandedFlow[]>();
    let returns: Map<number, ReturnedFlows> | undefined;
    const failures: number[] = [];
    let noColumnCount = 0;
    let alive = true;
    void (async () => {
      for (let offset = 0; offset < entries.length && alive; offset += FLOW_PAGE_SIZE) {
        const batch = await Promise.allSettled(entries.slice(offset, offset + FLOW_PAGE_SIZE).map(
          entry => untrack(() => this.loadPreview(entry)),
        ));
        if (!alive) return;
        batch.forEach((result, i) => {
          const id = entries[offset + i].id;
          // A successful null has no production column. An empty array
          // represents a column with zero net flow. Neither needs a retry.
          if (result.status === 'rejected') failures.push(id);
          else if (result.value.flows === null) noColumnCount++;
          else {
            flows.set(id, result.value.flows);
            if (result.value.returns) (returns ??= new Map()).set(id, result.value.returns);
          }
        });
        this.completed = offset + batch.length;
      }
      this.previews = {flows, returns: returns ?? emptyIndex.returns};
      this.failures = failures;
      this.noColumnCount = noColumnCount;
    })();
    return () => { alive = false; };
  }
  get flowFilterActive() { return !!this.input || !!this.output; }
  get active() { return this.flowFilterActive || this.textQuery.trim().length > 0; }
  get pending() {
    return (this.flowFilterActive || this.source().expanded || !!this.source().needsAllFlows)
      && this.completed < this.source().entries.length;
  }
  readonly matchingIds = $derived.by(() => {
    const checkFlow = this.flowFilterActive;
    if (checkFlow && !this.index.size) return [];
    const { entries, localize, processes } = this.source();
    const resolve = localize ?? ((_kind: string, name: string) => name);
    const tokens = this.textQuery
      .trim()
      .split(/\s+/)
      .map(token => normalizeSearch(token))
      .filter(Boolean);
    return entries.filter(entry => {
      if (tokens.length > 0) {
        const haystack = normalizeSearch(entrySearchParts(entry, resolve, processes).join(' '));
        if (!tokens.every(token => haystack.includes(token))) return false;
      }
      if (checkFlow) {
        const flows = this.index.get(entry.id);
        if (flows === undefined || !matchesMechanic(flows, this.input, this.output)) return false;
      }
      return true;
    }).map(entry => entry.id);
  });
  get visibleIds() { return this.active ? this.matchingIds : null; }
  setFilter(side: 'input' | 'output', filter: FlowFilter | null) { this[side] = filter; }
  clearFilters() { this.input = null; this.output = null; this.textQuery = ''; }
}
