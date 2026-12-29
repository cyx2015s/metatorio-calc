import {locationKey, locationLabel, visibleRows} from "./located.ts";
import type { Location, LocatedDualVar } from "../runtime/types";
import type { DualVar, ExternalInput, MechanicEntry, TimeScale } from '../runtime/types';
import { flowObjectKey, type ExpandedFlow } from '../mechanic-filter.ts';
import type { MechanicSolutionMap } from './workspace';
import type { Localize } from '../display-labels.ts';
import { presentFlow, isEnergyFlow, isHeatFlow } from '../dual-var.ts';
import { compactNumber } from '../format.ts';
import { isCargoKind, mechanicKindLabels, mechanicPrimary } from './presentation.ts';
import type { ProcessIndex } from './processes.ts';

export interface NetworkNode {
  location?: Location;
  id: string;
  kind: 'mechanic' | 'flow' | 'external';
  label: string;
  search: string;
  utility: boolean;
  entries: MechanicEntry[];
  flow?: DualVar;
  external?: ExternalInput;
  implicit?: boolean;
  target?: boolean;
  disabled?: boolean;
  unused?: boolean;
}
export interface NetworkContribution { mechanic: number; unitAmount: number; amount: number }
export interface NetworkEdge {
  id: string; source: string; target: string; label: string;
  kind: 'flow' | 'collapsed' | 'compatibility' | 'external';
  flow?: DualVar;
  /** 折叠后也保留流节点的地点，两端的设备都可能在其他星球。 */
  location?: Location;
  contributions: NetworkContribution[];
  utility: boolean;
}
export interface NetworkModel { nodes: NetworkNode[]; edges: NetworkEdge[]; solved: boolean }

export function networkFlowTarget(model: NetworkModel, flow: DualVar, location?: Location) {
  const key = networkFlowKey(flow), place = locationKey(location);
  const matches = (port: NetworkNode | NetworkEdge) => port.flow !== undefined &&
    (!location || locationKey(port.location) === place) && networkFlowKey(port.flow) === key;
  return model.nodes.find(node => node.kind === 'flow' && matches(node))?.id ??
    model.edges.find(matches)?.id;
}

/** Qualities of the pictured prototype, not of an unrelated machine or input. */
export function networkIconQualities(node: NetworkNode): string[] {
  if (node.flow) {
    const quality = presentFlow(node.flow, (_kind, name) => name).quality;
    return quality ? [quality] : [];
  }
  return [...new Set(node.entries.flatMap(({mechanic: m}) => {
    const prototype = m.process ? m.machine : m.type === 'recipe' ? m.recipe : m.type === 'solar' ? m.solar_panel
      : (m.type === 'generator' || m.type === 'fusion-generator') ? m.generator : m.type === 'boiler' ? m.boiler
      : (m.type === 'reactor' || m.type === 'fusion-reactor') ? m.reactor : m.type === 'plant' ? m.seed
      : isCargoKind(m.type) || ['spoil', 'item-fuel', 'item-launch', 'virtual-science'].includes(m.type) ? m.item : undefined;
    return prototype ? [prototype.quality] : [];
  }))];
}
export interface NetworkSource {
  entries: MechanicEntry[];
  index: ReadonlyMap<number, ExpandedFlow[]>;
  visibleIds: number[] | null;
  solutions: MechanicSolutionMap;
  solved: boolean;
  targets: DualVar[];
  locatedTargets?: LocatedDualVar[];
  locatedImplicitInputs?: LocatedDualVar[];
  locatedExternalInputs?: {id:number;flow:LocatedDualVar;penalty:number|null}[];
  externalInputs: ExternalInput[];
  implicitInputs: DualVar[];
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

/** Match Rust DualVar equality, including ordered fuel categories. */
export function networkFlowKey(flow: DualVar): string {
  if (typeof flow === 'object' && ('ItemFuel' in flow || 'ItemFuelSupply' in flow)) {
    return flowObjectKey(flow);
  }
  const canonical = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(canonical);
    if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value)
      .sort(([a], [b]) => a.localeCompare(b)).map(([key, child]) => [key, canonical(child)]));
    return value;
  };
  return JSON.stringify(canonical(flow));
}

export function networkRate(flow: DualVar, amount: number, timeScale: TimeScale): string {
  const value = Math.abs(amount);
  if (isEnergyFlow(flow)) {
    if (value >= 1e9) return `${compactNumber(value / 1e9)} GW`;
    if (value >= 1e6) return `${compactNumber(value / 1e6)} MW`;
    if (value >= 1e3) return `${compactNumber(value / 1e3)} kW`;
    return `${compactNumber(value)} W`;
  }
  const factor = timeScale === 'hours' ? 3600 : timeScale === 'minutes' ? 60 : 1;
  return `${compactNumber(value * factor)}${timeScale === 'hours' ? '/h' : timeScale === 'minutes' ? '/min' : '/s'}`;
}

/** 仅展示来自 runtime `add_conversion_flows` 的零成本兼容关系。
 * 这些边表示潜在可转换关系，而非求解得到的实际转运量；降温和抽热依赖原型数据，此处刻意不重建。 */
export function networkCompatible(from: DualVar, to: DualVar): boolean {
  if (from === 'HeatSupply') return to !== 'HeatSupply' && isHeatFlow(to);
  if (typeof from === 'object' && from.HeatAt) {
    if (to === 'Heat') return true;
    const hot = from.HeatAt.temperature;
    const cold = typeof to === 'object' ? to.HeatAt?.temperature : undefined;
    return hot != null && cold != null && hot > cold;
  }
  if (typeof from === 'string' || typeof to === 'string') return false;
  if ('Fluid' in from && 'Fluid' in to) {
    const source = from.Fluid as {name: string; temperature: [number, number]};
    const target = to.Fluid as typeof source;
    const a = source.temperature, b = target.temperature;
    return source.name === target.name && a[0] >= b[0] && a[1] <= b[1]
      && (a[0] !== b[0] || a[1] !== b[1]);
  }
  if ('ItemFuelSupply' in from && 'ItemFuel' in to) {
    const a = from.ItemFuelSupply as {category: string[]; has_burnt_result?: boolean};
    const b = to.ItemFuel as typeof a;
    return a.category.some(category => b.category.includes(category)) && (!a.has_burnt_result || !!b.has_burnt_result);
  }
  for (const kind of ['FluidHeat', 'FluidFuel'] as const) {
    if (kind in from && kind in to) {
      const a = from[kind]?.filter;
      const b = to[kind]?.filter;
      return !!a && !b;
    }
  }
  return false;
}

function utility(flow: DualVar): boolean {
  return isEnergyFlow(flow) || (typeof flow !== 'string' && 'Pollution' in flow);
}

export function buildNetwork(source: NetworkSource): NetworkModel {
  const nodes = new Map<string, NetworkNode>(), edges = new Map<string, NetworkEdge>();
  const filterLocationKey = source.locationFilter ? locationKey(source.locationFilter) : null;
  const scopedKey = (flow: DualVar, location?: Location) => `${locationKey(location)}|${networkFlowKey(flow)}`;
  const targetKeys = new Set([...source.targets.map(flow => scopedKey(flow)), ...(source.locatedTargets ?? []).map(f => scopedKey(f.flow, f.location))]);
  // 若电力或热量本身是生产目标，则属于该工厂主生产链，不按可选公共流隐藏。
  const isUtility = (flow: DualVar, location?: Location) => utility(flow) && !targetKeys.has(scopedKey(flow, location));
  const flowNode = (flow: DualVar, location?: Location) => {
    const id = `f:${location ? locationKey(location) + "|" : ""}${networkFlowKey(flow)}`;
    if (!nodes.has(id)) {
      const info = presentFlow(flow, source.localize);
      nodes.set(id, {id, kind: 'flow', label: [info.label, ...info.qualifiers].join('\n'),
        search: `${location ? locationLabel(location,source.localize) : ""} ${info.description} ${networkFlowKey(flow)}`, utility: isUtility(flow, location), entries: [], flow, location,
        target: targetKeys.has(scopedKey(flow, location))});
    }
    return nodes.get(id)!;
  };
  const edge = (from: string, to: string, flow: DualVar, location: Location | undefined, kind: NetworkEdge['kind'] = 'flow') => {
    const id = JSON.stringify([kind, from, to, location ? scopedKey(flow, location) : networkFlowKey(flow)]);
    if (!edges.has(id)) edges.set(id, {id, source: from, target: to, flow, location, kind,
      contributions: [], label: '', utility: !!(nodes.get(from)?.utility || nodes.get(to)?.utility)});
    return edges.get(id)!;
  };
  for (const entry of visibleRows(source.entries, source.visibleIds, source.locationFilter)) {
    if (source.onlyEnabled && !entry.enabled) continue;
    const m = entry.mechanic;
    const group = source.mergeRecipes && m.type === 'recipe'
      ? JSON.stringify(['recipe', locationKey(entry.location), m.recipe?.id, m.machine?.id]) : String(entry.id);
    const id = `m:${group}`;
    let node = nodes.get(id);
    if (!node) {
      const ref = mechanicPrimary(m, source.processes);
      const name = ref.mode ?? (source.localize(ref.prototypeKind, ref.name) || m.type);
      node = {id, kind: 'mechanic', label: name, search: '', utility: false, entries: [], location:entry.location};
      nodes.set(id, node);
    }
    node.entries.push(entry);
    for (const item of source.index.get(entry.id) ?? []) {
      // 先按地点隔离过滤，再做中间节点折叠，避免跨地点运输边重新把不同分区连起来。
      if (source.isolateLocations && locationKey(item.location ?? entry.location) !== locationKey(entry.location)) continue;
      if (!Number.isFinite(item.amount) || item.amount === 0 || !source.showUtilities && isUtility(item.flow, item.location ?? entry.location)) continue;
      const flow = flowNode(item.flow, item.location ?? entry.location);
      const link = item.amount < 0 ? edge(flow.id, id, item.flow, flow.location) : edge(id, flow.id, item.flow, flow.location);
      const scale = source.solved ? (entry.enabled ? source.solutions.get(entry.id)?.amount ?? 0 : 0) : 1;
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
    if (machine) node.label += `\n${source.localize('entity', machine.id)}`;
    node.search = node.entries.map(entry => `${JSON.stringify(entry.mechanic)} ${entry.id}`).join(' ') + ' ' + node.label;
    if (node.location) node.search += ` ${locationLabel(node.location,source.localize)}`;
  }
  // 完整视图保留孤立目标，使缺少供给的生产缺口保持可见。
  if (source.visibleIds === null && filterLocationKey === null) for (const flow of source.targets) {
    if (source.showUtilities || !isUtility(flow)) flowNode(flow);
  }
  if (source.visibleIds === null) for (const target of source.locatedTargets ?? []) {
    if (filterLocationKey !== null && locationKey(target.location) !== filterLocationKey) continue;
    if (source.showUtilities || !isUtility(target.flow, target.location)) flowNode(target.flow, target.location);
  }
  const usedFlows = [...nodes.values()].filter(node => node.flow);
  const externals = [
    ...source.externalInputs.map(external => ({flow: external.flow, external, implicit: false, location: undefined as Location | undefined})),
    ...source.implicitInputs.filter(flow => !source.externalInputs.some(input => networkFlowKey(input.flow) === networkFlowKey(flow)))
      .map(flow => ({flow, external: undefined, implicit: true, location: undefined as Location | undefined})),
    ...(source.locatedExternalInputs ?? []).map(input=>({flow:input.flow.flow, location:input.flow.location, external:{...input,flow:input.flow.flow},implicit:false})),
    ...(source.locatedImplicitInputs ?? []).filter(input=>!(source.locatedExternalInputs??[]).some(e=>scopedKey(e.flow.flow,e.flow.location)===scopedKey(input.flow,input.location))).map(input => ({flow: input.flow, location: input.location, external: undefined, implicit: true})),
  ];
  for (const input of externals) {
    if (filterLocationKey !== null && locationKey(input.location) !== filterLocationKey) continue;
    if (!source.showUtilities && isUtility(input.flow, input.location)) continue;
    const supplied = input.flow === 'Heat' && !input.implicit ? 'HeatSupply' : input.flow;
    if (!usedFlows.some(node => locationKey(node.location) === locationKey(input.location) && (networkFlowKey(node.flow!) === networkFlowKey(supplied) || networkCompatible(supplied, node.flow!)))) continue;
    const flow = flowNode(supplied, input.location), id = input.implicit ? `implicit:${flow.id}` : `external:${input.external!.id}`;
    const info = presentFlow(input.flow, source.localize);
    nodes.set(id, {id, kind: 'external', label: input.implicit ? '隐式输入' : '外部输入',
      search: `${input.location ? locationLabel(input.location,source.localize) : ''} ${info.description} ${input.implicit ? '隐式' : '外部'}`, utility: flow.utility, entries: [], ...input});
    edge(id, flow.id, input.flow, input.location, 'external');
  }
  // 不合并互相重叠的温度区间或燃料类别集合。
  const flows = [...nodes.values()].filter(node => node.kind === 'flow');
  const families = new Map<string, NetworkNode[]>();
  for (const node of flows) {
    const flow = node.flow!;
    const family = isHeatFlow(flow) ? 'heat' : typeof flow === 'string' ? undefined
      : 'Fluid' in flow ? `fluid:${(flow.Fluid as {name: string}).name}`
      : 'ItemFuelSupply' in flow || 'ItemFuel' in flow ? 'fuel'
      : 'FluidHeat' in flow ? 'fluid-heat' : 'FluidFuel' in flow ? 'fluid-fuel' : undefined;
    if (family) { const group = families.get(`${locationKey(node.location)}|${family}`) ?? []; group.push(node); families.set(`${locationKey(node.location)}|${family}`, group); }
  }
  for (const group of families.values()) for (const from of group) for (const to of group) {
    if (from.id !== to.id && networkCompatible(from.flow!, to.flow!)) edge(from.id, to.id, from.flow!, from.location, 'compatibility').label = '兼容';
  }
  for (const link of edges.values()) if (link.kind === 'flow') {
    link.label = source.solved
      ? networkRate(link.flow!, link.contributions.reduce((sum, c) => sum + Math.abs(c.amount), 0), source.timeScale)
      : `单位 ${[...new Set(link.contributions.map(c => networkRate(link.flow!, c.unitAmount, source.timeScale)))].join(' / ')}`;
  }
  const incomingById = new Map<string, NetworkEdge[]>(), outgoingById = new Map<string, NetworkEdge[]>();
  for (const link of edges.values()) {
    const incoming = incomingById.get(link.target) ?? []; incoming.push(link); incomingById.set(link.target, incoming);
    const outgoing = outgoingById.get(link.source) ?? []; outgoing.push(link); outgoingById.set(link.source, outgoing);
  }
  if (source.collapse) for (const node of flows) {
    if (node.target || node.utility) continue;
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
  return {nodes: [...nodes.values()], edges: [...edges.values()], solved: source.solved};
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
