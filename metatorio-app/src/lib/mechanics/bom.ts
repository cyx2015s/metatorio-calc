import type { BeaconConfig, CatalogKind, IdWithQuality, Location, MechanicEntry, SolarBalance } from '../runtime/types';
import type { summarizePreviews } from './energy-summary';
import type { MechanicSolutionMap } from './workspace';
import { compactNumber } from '../format.ts';
import { groupModules, variantKey } from './inventory.ts';
import { locationKey } from './located.ts';
import type { ProcessIndex } from './processes';
import { shipmentRate } from './item-route.ts';
import { machineKind } from './presentation.ts';

export type ActiveMechanic = MechanicEntry & { amount: number };

export function activeMechanics(entries: readonly MechanicEntry[], loads: MechanicSolutionMap) {
  const rows: ActiveMechanic[] = [];
  for (const entry of entries) {
    if (!entry.enabled) continue;
    const solution = loads.get(entry.id);
    const amount = solution?.amount;
    if (amount != null && Number.isFinite(amount) && amount > 0) rows.push({...entry, ...(solution?.location && {location: solution.location}), amount});
  }
  return rows;
}

export interface BomModuleRow extends IdWithQuality {
  key: string;
  exact: number;
  ceil: number;
}
interface Building extends BomModuleRow { kind: CatalogKind; estimated: boolean }
export function transportRows(entries: readonly ActiveMechanic[], catalog: ProcessIndex) {
  const rows = [];
  for (const {id, location, mechanic: m, amount} of entries) {
    if (!m.process || !m.item || !m.peer) continue;
    rows.push({id, location, process: m.process, machine: m.machine, item: m.item, peer: m.peer,
      rate: shipmentRate(m, amount, catalog)});
  }
  return rows.sort((a, b) => (b.rate ?? 0) - (a.rate ?? 0) || a.id - b.id);
}
export type BomBucket = ReturnType<typeof aggregateBomBucket>;

/** 正用量不是可忽略的净流残差，即使比最小 SI 前缀还小。 */
export function bomQuantity(amount: number) {
  const shown = compactNumber(amount);
  return shown === '0' && amount !== 0 ? amount.toExponential(3) : shown;
}

function units(exact: number) {
  if (!Number.isFinite(exact) || exact <= 0) return 0;
  // A tiny excess can be a real load. Match the equipment inspector:
  // dedicated machines round up per operation, even just above an integer.
  return Math.ceil(exact);
}

function compare(a: BomModuleRow, b: BomModuleRow) {
  return b.exact - a.exact || b.ceil - a.ceil || a.id.localeCompare(b.id) || a.quality.localeCompare(b.quality);
}

/** 普通概览只计设备，打开清单后再估塔与蓄电器。 */
export function buildingsFor(entries: readonly ActiveMechanic[], solar: Record<number, SolarBalance | null> = {}) {
  const buildings = new Map<string, Building>();
  function add(kind: CatalogKind, ref: IdWithQuality | undefined, exact: number, estimated = false) {
    if (!ref?.id || !Number.isFinite(exact) || exact <= 0) return;
    const quality = ref.quality || 'normal';
    // A single entity can run an ordinary recipe and an extension-defined process.
    // Picker namespaces are only presentation hints, never inventory identity.
    const key = variantKey(ref);
    const row = buildings.get(key);
    // 即使同型，独立工序仍需各自的整机。
    if (row) {
      if (row.kind !== kind) row.kind = 'entity';
      row.estimated ||= estimated;
      row.exact += exact;
      row.ceil += units(exact);
    } else buildings.set(key, {key, id: ref.id, quality, kind, exact, ceil: units(exact), estimated});
  }
  for (const {id, mechanic: m, amount} of entries) {
    if (m.machine) add(machineKind(m.type), m.machine, amount);
    const balance = m.accumulator && solar[id];
    if (balance && !balance.continuous_daylight && balance.recommended_accumulators != null) {
      add('accumulator', m.accumulator, amount * balance.recommended_accumulators, true);
    }
  }
  return [...buildings.values()].sort(compare);
}

type ItemCounts = Map<string, BomModuleRow>;
function count(items: ItemCounts, ref: IdWithQuality, exact: number, ceil: number) {
  if (!ref?.id || !Number.isFinite(exact) || exact <= 0) return;
  const quality = ref.quality || 'normal';
  const key = variantKey(ref);
  const row = items.get(key);
  if (row) {
    row.exact += exact;
    row.ceil += ceil;
  } else items.set(key, {key, id: ref.id, quality, exact, ceil});
}

/** 配置记录的是整组塔的插件总数。将相同插件合并后按每座塔的平均装配分组。
 * 原型名和品质均参与身份，插件顺序和重复条目不影响分组。 */
function contents(config: BeaconConfig) {
  return groupModules(config.modules ?? [])
    .sort((a, b) => a.key < b.key ? -1 : a.key > b.key ? 1 : 0)
    .map(({item, count}) => [item.id, item.quality || 'normal', count / config.count] as const);
}

interface Towers {
  beacon: IdWithQuality;
  modules: ReturnType<typeof contents>;
  exact: number;
  estimate: number;
  minimum: number;
  last: number;
  onOne: number;
}

export function aggregateBomBucket(entries: readonly ActiveMechanic[], preview: ReturnType<typeof summarizePreviews> | null) {
  const machineModules: ItemCounts = new Map(), beacons: ItemCounts = new Map(), beaconModules: ItemCounts = new Map();
  const groups = new Map<string, Towers>();
  for (const {id, location, amount} of entries) {
    const installed = preview?.installed[id];
    if (!installed) continue;
    const machines = units(amount);
    for (const module of installed.modules) count(machineModules, module, amount, machines);
    for (const config of installed.beacons) {
      const {beacon, count: towers} = config;
      if (!beacon?.id || !(towers > 0)) continue;
      const modules = contents(config);
      const key = JSON.stringify([locationKey(location), beacon.id, beacon.quality || 'normal', modules]);
      let group = groups.get(key);
      if (!group) {
        group = {beacon, modules, exact: 0, estimate: 0, minimum: 0, last: id, onOne: 0};
        groups.set(key, group);
      }
      const share = Math.max(config.share ?? 1, 1);
      group.exact += amount * towers / share;
      group.estimate += machines * towers / share;
      // 一台机器可能有多条相同的塔配置，单机需求要合计。
      group.onOne = (group.last === id ? group.onOne : 0) + towers;
      group.last = id;
      group.minimum = Math.max(group.minimum, group.onOne);
    }
  }
  for (const group of groups.values()) {
    const installed = Math.max(group.minimum, units(group.estimate));
    count(beacons, group.beacon, group.exact, installed);
    for (const [id, quality, perTower] of group.modules) {
      count(beaconModules, {id, quality}, group.exact * perTower, units(installed * perTower));
    }
  }
  return {
    buildings: buildingsFor(entries, preview?.solar),
    machineModules: [...machineModules.values()].sort(compare),
    beacons: [...beacons.values()].sort(compare),
    beaconModules: [...beaconModules.values()].sort(compare),
  };
}

export function groupEntriesByLocation(entries: readonly ActiveMechanic[]) {
  const groups = new Map<string, {key: string; location?: Location; entries: ActiveMechanic[]}>();
  for (const entry of entries) {
    const key = locationKey(entry.location);
    const group = groups.get(key);
    if (group) group.entries.push(entry);
    else groups.set(key, {key, location: entry.location, entries: [entry]});
  }
  return [...groups.values()].sort((a, b) => a.key.localeCompare(b.key));
}
