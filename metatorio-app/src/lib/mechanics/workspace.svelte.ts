import { untrack } from 'svelte';
import type { Location, MechanicEntry } from '../runtime/types';
import { FLOW_PAGE_SIZE, matchesMechanic, type ExpandedFlow, type FlowFilter } from '../mechanic-filter';
import { displayIndex } from './rates';
import type { MechanicSolutionMap } from './workspace';
import { normalizeSearch } from '../rich-text';
import { locationKey, locationLabel, transportLabel } from './located';
import { mechanicKindLabels, mechanicPrimary } from './presentation';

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
}

function machineKindForEntry(entry: MechanicEntry): string {
  const kind = entry.mechanic.type;
  if (kind === 'mining') return 'mining-machine';
  if (kind === 'tile-extract') return 'entity';
  return 'machine';
}

function entrySearchParts(entry: MechanicEntry, localize: (kind: string, name: string) => string): string[] {
  const m = entry.mechanic;
  const parts: string[] = [m.type, mechanicKindLabels[m.type] ?? ''];
  if (entry.transport) parts.push(entry.transport, transportLabel(entry.transport));
  const primary = mechanicPrimary(m);
  if (primary.name) {
    parts.push(primary.name, localize(primary.kind, primary.name));
  }
  if (primary.quality && primary.quality !== 'normal') {
    parts.push(primary.quality, localize('quality', primary.quality));
  }
  if (m.machine?.id) {
    const mk = machineKindForEntry(entry);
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
  for (const mod of m.module_config?.modules ?? []) {
    parts.push(mod.id, localize('module', mod.id));
  }
  for (const beacon of m.module_config?.beacons ?? []) {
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

const emptyIndex: ReadonlyMap<number, ExpandedFlow[]> = new Map();

/** Shared query and expansion state; the workspace owns its reactive lifecycle. */
export class MechanicWorkspaceState {
  private filters = $state<{input: FlowFilter | null; output: FlowFilter | null}>({input: null, output: null});
  textQuery = $state('');
  locationFilter = $state<Location | null>(null);
  private previews = $state.raw(emptyIndex);
  readonly index = $derived.by(() => {
    if (!this.previews.size) return this.previews;
    const { entries, solutions } = this.source();
    return displayIndex(this.previews, entries, solutions);
  });
  failures = $state.raw<number[]>([]);
  completed = $state(0);
  retry = $state(0);
  private source: () => MechanicWorkspaceSource;
  private loadFlow: (entry: MechanicEntry) => Promise<ExpandedFlow[]>;
  private previousScope = '';

  get input() { return this.filters.input; }
  set input(value: FlowFilter | null) { this.filters.input = value; }
  get output() { return this.filters.output; }
  set output(value: FlowFilter | null) { this.filters.output = value; }

  constructor(source: () => MechanicWorkspaceSource,
    load: (entry: MechanicEntry) => Promise<ExpandedFlow[]>) {
    this.source = source;
    this.loadFlow = load;
  }

  syncScope() {
    const {project, factory, scopeKey} = this.source();
    const scope = scopeKey ?? `${project ?? 0}:${factory ?? 0}`;
    if (scope === this.previousScope) return;
    this.previousScope = scope;
    untrack(() => { this.clearFilters(); this.previews = emptyIndex; this.failures = []; this.completed = 0; });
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
    this.previews = emptyIndex;
    this.failures = [];
    this.completed = 0;
    if (!entries.length) return;
    const index = new Map<number, ExpandedFlow[]>();
    const failures: number[] = [];
    let alive = true;
    void (async () => {
      for (let offset = 0; offset < entries.length && alive; offset += FLOW_PAGE_SIZE) {
        const batch = await Promise.allSettled(entries.slice(offset, offset + FLOW_PAGE_SIZE).map(
          entry => untrack(() => this.loadFlow(entry)),
        ));
        if (!alive) return;
        batch.forEach((result, i) => {
          const id = entries[offset + i].id;
          if (result.status === 'fulfilled') index.set(id, result.value);
          else failures.push(id);
        });
        this.completed = offset + batch.length;
      }
      this.previews = index;
      this.failures = failures;
    })();
    return () => { alive = false; };
  }
  get flowFilterActive() { return !!this.input || !!this.output; }
  get active() { return this.flowFilterActive || this.textQuery.trim().length > 0 || this.locationFilter !== null; }
  get pending() {
    return (this.flowFilterActive || this.source().expanded || !!this.source().needsAllFlows)
      && this.completed < this.source().entries.length;
  }
  readonly matchingIds = $derived.by(() => {
    const checkFlow = this.flowFilterActive;
    if (checkFlow && !this.index.size) return [];
    const { entries, localize } = this.source();
    const resolve = localize ?? ((_kind: string, name: string) => name);
    const tokens = this.textQuery
      .trim()
      .split(/\s+/)
      .map(token => normalizeSearch(token))
      .filter(Boolean);
    const targetLocationKey = this.locationFilter ? locationKey(this.locationFilter) : null;
    return entries.filter(entry => {
      if (targetLocationKey !== null && locationKey(entry.location) !== targetLocationKey) return false;
      if (tokens.length > 0) {
        const haystack = normalizeSearch(entrySearchParts(entry, resolve).join(' '));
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
  clearFilters() { this.input = null; this.output = null; this.textQuery = ''; this.locationFilter = null; }
}
