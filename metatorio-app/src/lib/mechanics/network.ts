import {locationKey, locationLabel, productionGroup, visibleRows} from "./located.ts";
import type { Location, FlowChannel, SolveDiagnostics } from '../runtime/types';
import { exactFlowKey, balanceKey, purchasePort, sourceKey } from '../flow-key.ts';
import { physicalRoutes, port, upstreamPorts, visibleRoutes, type Port } from './routes.ts';
import type { DualVar, ExternalInput, MechanicEntry, TimeScale } from '../runtime/types';
import type { ExpandedFlow } from '../mechanic-filter';
import type { MechanicSolutionMap } from './workspace';
import type { Localize } from '../display-labels.ts';
import { presentFlow, isEnergyFlow, channelLabel } from '../dual-var.ts';
import { rateMagnitude } from '../flow-rate.ts';
import { selected, selectors } from './editor.ts';
import { mechanicKindLabels, mechanicPrimary } from './presentation.ts';
import type { ProcessIndex } from './processes.ts';

export interface NetworkNode {
  location?: Location;
  id: string;
  kind: 'mechanic' | 'flow' | 'external' | 'transfer';
  label: string;
  search: string;
  utility: boolean;
  entries: MechanicEntry[];
  flow?: DualVar;
  channel?: FlowChannel;
  detail?: string;
  external?: ExternalInput;
  implicit?: boolean;
  target?: boolean;
  disabled?: boolean;
  unused?: boolean;
}
export interface NetworkContribution { mechanic: number; unitAmount: number; amount: number }
export interface NetworkEdge {
  id: string; source: string; target: string; label: string;
  kind: 'flow' | 'collapsed' | 'transfer' | 'external';
  flow?: DualVar;
  /** 折叠后也保留流节点的地点，两端的设备都可能在其他星球。 */
  location?: Location;
  contributions: NetworkContribution[];
  utility: boolean;
}
export interface NetworkModel { nodes: NetworkNode[]; edges: NetworkEdge[]; solved: boolean }

/** Trace the selected activity's physical port. Never redirect a hidden
 * or idle load to a sibling burner or to a different launch capacity. */
export function networkFlowTarget(model: NetworkModel, flow: DualVar, location?: Location, mechanicId?: number) {
  const key = balanceKey(flow, location);
  const matches = (element: NetworkNode | NetworkEdge) =>
    element.flow !== undefined && balanceKey(element.flow, element.location) === key;
  if (mechanicId !== undefined) {
    for (const edge of model.edges) {
      if (!matches(edge)) continue;
      const part = edge.contributions.find(c => c.mechanic === mechanicId);
      if (!part) continue;
      if (edge.kind === 'collapsed') return edge.id;
      return part.unitAmount < 0 ? edge.source : edge.target;
    }
    return;
  }
  // Net balance rows represent the public port. There can be several
  // entirely private channels with no meaningful single selection.
  const pools = model.nodes.filter(node => node.kind === 'flow' && matches(node));
  const visible = pools.find(node => node.channel === 'shared') ?? pools.find(node => node.channel === 'outlet');
  if (visible) return visible.id;
  const collapsed = model.edges.filter(edge => edge.kind === 'collapsed' && matches(edge));
  if (pools.length + collapsed.length === 1) return (pools[0] ?? collapsed[0]).id;
}

/** Qualities of the pictured prototype, not of an unrelated machine or input. */
export function networkIconQualities(node: NetworkNode): string[] {
  if (node.flow) {
    const quality = presentFlow(node.flow, (_kind, name) => name).quality;
    return quality ? [quality] : [];
  }
  return [...new Set(node.entries.flatMap(({mechanic: m}) => {
    const role = selectors(m.type)[0]?.role;
    const prototype = role && selected(m, role);
    return typeof prototype === 'object' ? [prototype.quality] : [];
  }))];
}
type Resource = Pick<ExternalInput, 'flow' | 'location'>;
export interface NetworkSource {
  entries: MechanicEntry[];
  index: ReadonlyMap<number, ExpandedFlow[]>;
  report?: SolveDiagnostics;
  visibleIds: number[] | null;
  solutions: MechanicSolutionMap;
  solved: boolean;
  targets: Resource[];
  externalInputs: ExternalInput[];
  implicitInputs: Resource[];
  localize: Localize;
  processes?: ProcessIndex;
  timeScale: TimeScale;
  mergeRecipes: boolean;
  collapse: boolean;
  showUtilities: boolean;
  onlyEnabled: boolean;
  /** Display internal flows without cross-partition connections. */
  isolateLocations?: boolean;
  /** Optional location filter: keep mechanics belonging to this location and their cross-location connecting flows. */
  locationFilter?: Location | null;
}

function utility(flow: DualVar): boolean {
  return isEnergyFlow(flow) || (typeof flow !== 'string' && 'Pollution' in flow);
}

export function buildNetwork(source: NetworkSource): NetworkModel {
  const graph = startGraph(source);
  addActivities(graph);
  addTransfers(graph);
  addBoundary(graph);
  labelRates(graph);
  if (source.collapse) collapseIntermediates(graph);
  return {nodes: [...graph.nodes.values()], edges: [...graph.edges.values()], solved: source.solved};
}

type Graph = ReturnType<typeof startGraph>;

function startGraph(source: NetworkSource) {
  const nodes = new Map<string, NetworkNode>(), edges = new Map<string, NetworkEdge>();
  const filterLocationKey = source.locationFilter ? locationKey(source.locationFilter) : null;
  const report = source.solved ? source.report : undefined;
  const routes = physicalRoutes(report?.transfers, source.locationFilter);
  const orders = report?.boundary?.filter(b => b.role === 'order');
  const targetKeys = new Set(orders
    ? orders.map(({resource: r}) => balanceKey(r.flow, r.location))
    : source.targets.map(t => balanceKey(t.flow, t.location)));
  const essential = upstreamPorts(routes, targetKeys);
  const isTarget = (p: Port) => (p.channel === 'shared' || p.channel === 'outlet') && targetKeys.has(p.key);
  const isUtility = (p: Port) => utility(p.flow) && !isTarget(p) && !essential.has(p.id);
  const visible = (p: Port) => source.showUtilities || !isUtility(p);
  const flowNode = (p: Port) => {
    const {id, flow, location, channel} = p;
    if (!nodes.has(id)) {
      const info = presentFlow(flow, source.localize);
      const tag = channelLabel(flow, channel);
      const label = [info.label, ...info.qualifiers, tag].filter(Boolean).join('\n');
      nodes.set(id, {id, kind: 'flow', label,
        search: `${location ? locationLabel(location, source.localize) : ''} ${info.description} ${tag} ${p.key}`, utility: isUtility(p), entries: [], flow, location, channel,
        target: isTarget(p), detail: tag});
    }
    return nodes.get(id)!;
  };
  const edge = (from: string, to: string, flow: DualVar, location: Location | undefined, kind: NetworkEdge['kind'] = 'flow', leg?: number) => {
    const id = JSON.stringify([kind, from, to, balanceKey(flow, location), leg]);
    if (!edges.has(id)) edges.set(id, {id, source: from, target: to, flow, location, kind,
      contributions: [], label: '', utility: !!(nodes.get(from)?.utility || nodes.get(to)?.utility)});
    return edges.get(id)!;
  };
  const complete = source.visibleIds === null;
  const inScope = (p: Port) => filterLocationKey === null || locationKey(p.location) === filterLocationKey;
  const rate = (p: Port, amount: number) => rateMagnitude(p.flow, amount, source.timeScale);
  return {source, nodes, edges, visible, flowNode, edge, routes, orders, report, complete, inScope, rate};
}

function addActivities({source, nodes, visible, flowNode, edge}: Graph) {
  for (const entry of visibleRows(source.entries, source.visibleIds, source.locationFilter)) {
    if (source.onlyEnabled && !entry.enabled) continue;
    const m = entry.mechanic;
    const load = source.solved ? source.solutions.get(entry.id) : undefined;
    const qualified = load?.channels;
    // Distinct physical channels never meet just because two machines
    // have the same recipe. Unqualified variants can share a display group.
    const group = productionGroup(entry, source.mergeRecipes);
    const id = `m:${source.mergeRecipes && m.recipe && qualified?.length ? JSON.stringify([group, qualified]) : group}`;
    let node = nodes.get(id);
    if (!node) {
      const ref = mechanicPrimary(m, source.processes);
      const name = ref.mode ?? (source.localize(ref.prototypeKind, ref.name) || m.type);
      node = {id, kind: 'mechanic', label: name, search: '', utility: false, entries: [], location: entry.location};
      nodes.set(id, node);
    }
    node.entries.push(entry);
    const scale = source.solved ? (entry.enabled ? load?.amount ?? 0 : 0) : 1;
    // Idle and disabled rows remain editable. They cannot conduct a solved path.
    if (!(scale > 0)) continue;
    const ports = source.index.get(entry.id);
    if (!ports) continue;
    const channels = qualified?.length ? new Map(qualified.map(([key, c]) => [exactFlowKey(key), c])) : undefined;
    for (const item of ports) {
      const location = item.location ?? entry.location;
      if (source.isolateLocations && locationKey(location) !== locationKey(entry.location)) continue;
      if (!Number.isFinite(item.amount) || item.amount === 0) continue;
      const p = port(item.flow, location, channels?.get(exactFlowKey(item.flow)));
      if (!visible(p)) continue;
      const flow = flowNode(p);
      const link = item.amount < 0 ? edge(flow.id, id, item.flow, location) : edge(id, flow.id, item.flow, location);
      link.contributions.push({mechanic: entry.id, unitAmount: item.amount, amount: item.amount * scale});
    }
  }
  for (const node of nodes.values()) if (node.kind === 'mechanic') {
    node.disabled = node.entries.every(entry => !entry.enabled);
    node.unused = source.solved && node.entries.every(entry => !entry.enabled || !source.solutions.get(entry.id)?.amount);
    const type = node.entries[0].mechanic.type;
    const label = mechanicKindLabels[type] ?? type;
    node.label += `\n${label}`;
    if (node.entries.length > 1) node.label += ` · ${node.entries.length} 个机制`;
    const qualities = networkIconQualities(node);
    if (qualities.length > 1 || qualities.some(quality => quality !== 'normal')) {
      node.label += `\n${qualities.map(quality => source.localize('quality', quality)).join(' / ')}`;
    }
    const machine = node.entries[0].mechanic.machine;
    if (machine && mechanicPrimary(node.entries[0].mechanic).role !== "machine") node.label += `\n${source.localize('entity', machine.id)}`;
    node.search = node.entries.map(entry => `${JSON.stringify(entry.mechanic)} ${entry.id}`).join(' ') + ' ' + node.label;
    for (const location of [node.location, node.entries[0].mechanic.platform]) {
      if (location) node.search += ` ${locationLabel(location, source.localize)}`;
    }
  }
}

function addTransfers({routes, visible, complete, nodes, flowNode, edge, rate}: Graph) {
  // A cooling column has two outputs. Keeping the allocation as a node
  // accounts for its one input even if another path has identical endpoints.
  const shown = visibleRoutes(routes, visible, complete ? undefined : nodes.keys());
  shown.forEach(({from, to, amount, heat}, i) => {
    const input = flowNode(from);
    if (!heat) {
      edge(input.id, flowNode(to).id, from.flow, from.location, 'transfer', i).label = rate(from, amount);
      return;
    }
    const id = `t:${JSON.stringify([from.id, to.id, heat.port.id, i])}`;
    const detail = `降温 ${rate(from, amount)} · 释放 ${rate(heat.port, heat.watts)}`;
    nodes.set(id, {id, kind: 'transfer', entries: [], label: '降温', detail, search: detail, utility: false, location: from.location});
    edge(input.id, id, from.flow, from.location, 'transfer').label = rate(from, amount);
    if (visible(to)) edge(id, flowNode(to).id, to.flow, to.location,'transfer').label = rate(to, amount);
    if (visible(heat.port)) edge(id, flowNode(heat.port).id, heat.port.flow, heat.port.location,'transfer').label = rate(heat.port, heat.watts);
  });
}

function addBoundary({source, report, orders, complete, inScope, visible, nodes, flowNode, edge, rate}: Graph) {
  // A boundary is attached once, no matter how many orders or expressions
  // mention it. A metered outlet already carries its share of the total.
  const quotes = new Map(source.externalInputs.map(q => [sourceKey(q.flow, q.location), q]));
  const terminal = (p: Port, key: 'disposal' | 'external' | 'implicit' | 'open_input' | 'order',
    label: string, amount?: number, external?: ExternalInput, cost?: number) => {
    if (!inScope(p) || !visible(p) || (!complete && !nodes.has(p.id))) return;
    const flow = flowNode(p);
    const id = key + ':' + p.id;
    const quantity = amount != null ? rate(p, amount) : '';
    const outbound = key === 'disposal';
    const money = cost != null ? `费用 ${cost}` : external ? `单价 ${external.penalty}` : '';
    const detail = [label, quantity, money].filter(Boolean).join(' · ');
    nodes.set(id,{id, kind: 'external', label, detail, search: `${label} ${flow.search}`, utility: flow.utility,
      entries: [], flow: p.flow, location: p.location, external, implicit: key === 'implicit'});
    const [start, end] = outbound ? [flow.id, id] : [id, flow.id];
    edge(start, end, p.flow, p.location,'external').label = quantity;
  };
  const purchase = (flow: DualVar, location?: Location | null, amount?: number, cost?: number) => {
    const p = port(purchasePort(flow), location);
    if (!source.solved && !nodes.has(p.id)) return;
    const quote = quotes.get(sourceKey(flow, p.location));
    terminal(p, quote ? 'external' : 'implicit', quote ? '外部输入' : '隐式输入', amount, quote, cost);
  };
  if (complete && !orders) for (const row of source.targets) {
    const p = port(row.flow, row.location);
    if (inScope(p)) flowNode(p);
  }
  if (source.solved) {
    for (const {resource: r, role, amount} of report?.boundary ?? []) {
      if (amount == null) continue;
      const p = port(r.flow, r.location);
      if (role === 'open_input' || (role === 'order' && amount < 0)) {
        if (amount < 0) terminal(p, role, role === 'order' ? '负目标输入' : '开放输入', -amount);
        continue;
      }
      if (!inScope(p)) continue;
      const outlet = nodes.get(port(r.flow, r.location,'outlet').id);
      const pool = nodes.get(p.id);
      const label = role === 'order' ? '目标实交' : '结余';
      const total = `${label}合计 ${rate(p, amount)}`;
      if (outlet) outlet.detail = total;
      if (pool) pool.detail = total;
      else if (!outlet && complete && visible(p)) flowNode(p).detail = total;
    }
    for (const {resource: r, amount, cost} of report?.supplies ?? []) {
      if (amount != null && amount > 0) purchase(r.flow, r.location, amount, cost ?? undefined);
    }
    for (const {resource: r, amount, cost} of report?.disposals ?? []) {
      if (amount != null && amount > 0) terminal(port(r.flow, r.location),'disposal','处置', amount, undefined, cost ?? undefined);
    }
  } else {
    for (const q of quotes.values()) purchase(q.flow, q.location);
    for (const r of source.implicitInputs) {
      if (!quotes.has(sourceKey(r.flow, r.location))) purchase(r.flow, r.location);
    }
  }
}

function labelRates({source, edges}: Graph) {
  for (const link of edges.values()) if (link.kind === 'flow') {
    link.label = source.solved
      ? rateMagnitude(link.flow!, link.contributions.reduce((sum, c) => sum + Math.abs(c.amount), 0), source.timeScale)
      : `单位 ${[...new Set(link.contributions.map(c => rateMagnitude(link.flow!, c.unitAmount, source.timeScale)))].join(' / ')}`;
  }
}

function collapseIntermediates({nodes, edges, edge}: Graph) {
  const incomingById = new Map<string, NetworkEdge[]>(), outgoingById = new Map<string, NetworkEdge[]>();
  for (const link of edges.values()) {
    const incoming = incomingById.get(link.target) ?? []; incoming.push(link); incomingById.set(link.target, incoming);
    const outgoing = outgoingById.get(link.source) ?? []; outgoing.push(link); outgoingById.set(link.source, outgoing);
  }
  for (const node of nodes.values()) {
    // A surplus is a real endpoint even with one producer and one consumer.
    if (node.kind !== 'flow' || node.target || node.utility || node.detail) continue;
    const incoming = incomingById.get(node.id) ?? [];
    const outgoing = outgoingById.get(node.id) ?? [];
    if (incoming.length !== 1 || outgoing.length !== 1) continue;
    const a = incoming[0], b = outgoing[0];
    if (nodes.get(a.source)?.kind !== 'mechanic' || nodes.get(b.target)?.kind !== 'mechanic' || a.source === b.target) continue;
    const combined = edge(a.source, b.target, node.flow!, node.location, 'collapsed');
    combined.contributions = [...a.contributions, ...b.contributions];
    combined.label = `${node.label.replaceAll('\n', ' · ')}\n产 ${a.label} → 耗 ${b.label}`;
    edges.delete(a.id); edges.delete(b.id); nodes.delete(node.id);
  }
}

export interface NetworkViewState {
  positions: Map<string, {x: number; y: number}>;
  zoom?: number;
  pan?: {x: number; y: number};
  collapse: boolean;
  showUtilities: boolean;
  onlyEnabled: boolean;
  query: string;
  selected?: string;
  selectedMechanic?: number | null;
  iconScale?: number;
  chainScope?: 'direct' | 'chain';
}
export function createNetworkViewState(): NetworkViewState {
  return {positions: new Map(), collapse: true, showUtilities: false, onlyEnabled: false, query: ''};
}
