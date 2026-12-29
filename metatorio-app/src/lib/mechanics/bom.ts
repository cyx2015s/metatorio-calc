import type { BeaconConfig, CargoKind, CatalogKind, IdWithQuality, Location, MechanicEntry, SolarBalance } from '../runtime/types';
import type { MechanicSolutionMap } from './workspace';
import { compactNumber } from '../format.ts';
import { locationKey } from './located.ts';
import { isCargoKind } from './presentation.ts';

export type ActiveMechanic = MechanicEntry & { amount: number };

export function activeMechanics(entries: readonly MechanicEntry[], loads: MechanicSolutionMap) {
  const rows: ActiveMechanic[] = [];
  for (const entry of entries) {
    if (!entry.enabled) continue;
    const amount = loads.get(entry.id)?.amount;
    if (amount != null && Number.isFinite(amount) && amount > 0) rows.push({...entry, amount});
  }
  return rows;
}

export interface BomModuleRow extends IdWithQuality {
  key: string;
  exact: number;
  ceil: number;
}
interface Building extends BomModuleRow { kind: CatalogKind; estimated: boolean }
export interface BomTransportRow {
  id: number;
  transport: CargoKind;
  location?: Location;
  item: IdWithQuality;
  rate: number;
}
export type BomBucket = ReturnType<typeof aggregateBomBucket>;

/** 正用量不是可忽略的净流残差，即使比最小 SI 前缀还小。 */
export function bomQuantity(amount: number) {
  const shown = compactNumber(amount);
  return shown === '0' && amount !== 0 ? amount.toExponential(3) : shown;
}

function units(exact: number) {
  if (!Number.isFinite(exact) || exact <= 0) return 0;
  // 消除整机边界的 LP 浮点尾差，正用量至少需要一台。
  const nearest = Math.round(exact);
  return Math.max(1, Math.abs(exact - nearest) < 1e-6 ? nearest : Math.ceil(exact));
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
    const key = JSON.stringify([ref.id, quality]);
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
    switch (m.type) {
      case 'recipe': add('machine', m.machine, amount); break;
      case 'mining': add('mining-machine', m.machine, amount); break;
      case 'process': add('entity', m.machine, amount); break;
      case 'generator': add('generator', m.generator, amount); break;
      case 'fusion-generator': add('fusion-generator', m.generator, amount); break;
      case 'boiler': add('boiler', m.boiler, amount); break;
      case 'reactor': add('reactor', m.reactor, amount); break;
      case 'fusion-reactor': add('fusion-reactor', m.reactor, amount); break;
      case 'solar': {
        add('solar-panel', m.solar_panel, amount);
        const balance = solar[id];
        if (balance && !balance.continuous_daylight && balance.recommended_accumulators != null) {
          add('accumulator', m.accumulator, amount * balance.recommended_accumulators, true);
        }
      }
    }
  }
  return [...buildings.values()].sort(compare);
}

type ItemCounts = Map<string, BomModuleRow>;
function count(items: ItemCounts, ref: IdWithQuality, exact: number, ceil: number) {
  if (!ref?.id || !Number.isFinite(exact) || exact <= 0) return;
  const quality = ref.quality || 'normal';
  const key = JSON.stringify([ref.id, quality]);
  const row = items.get(key);
  if (row) {
    row.exact += exact;
    row.ceil += ceil;
  } else items.set(key, {key, id: ref.id, quality, exact, ceil});
}

/** 配置记录的是整组塔的插件总数。将相同插件合并后按每座塔的平均装配分组。
 * 原型名和品质均参与身份，插件顺序和重复条目不影响分组。 */
function contents(config: BeaconConfig) {
  const totals = new Map<string, {module: IdWithQuality; amount: number}>();
  for (const [module, amount] of config.modules ?? []) {
    if (!module?.id || !(amount > 0)) continue;
    const key = JSON.stringify([module.id, module.quality || 'normal']);
    const row = totals.get(key);
    if (row) row.amount += amount;
    else totals.set(key, {module, amount});
  }
  return [...totals.keys()].sort().map(key => {
    const {module, amount} = totals.get(key)!;
    return [module.id, module.quality || 'normal', amount / config.count] as const;
  });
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

export function aggregateBomBucket(entries: readonly ActiveMechanic[], solar: Record<number, SolarBalance | null> = {}) {
  const machineModules: ItemCounts = new Map(), beacons: ItemCounts = new Map(), beaconModules: ItemCounts = new Map();
  const transports: BomTransportRow[] = [];
  const groups = new Map<string, Towers>();
  for (const {id, location, mechanic: m, amount} of entries) {
    if (isCargoKind(m.type) && m.item) {
      transports.push({id, transport: m.type, location, item: m.item, rate: amount});
      continue;
    }
    if ((m.type !== 'recipe' && m.type !== 'mining') || !m.module_config) continue;
    const machines = units(amount);
    for (const module of m.module_config.modules ?? []) count(machineModules, module, amount, machines);
    for (const config of m.module_config.beacons ?? []) {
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
    buildings: buildingsFor(entries, solar),
    machineModules: [...machineModules.values()].sort(compare),
    beacons: [...beacons.values()].sort(compare),
    beaconModules: [...beaconModules.values()].sort(compare),
    transports: transports.sort((a, b) => b.rate - a.rate || a.id - b.id),
  };
}

export function groupEntriesByLocation(entries: readonly ActiveMechanic[]) {
  const groups = new Map<string, {key: string; location: Location; entries: ActiveMechanic[]}>();
  for (const entry of entries) {
    if (!entry.location) continue;
    const key = locationKey(entry.location);
    const group = groups.get(key);
    if (group) group.entries.push(entry);
    else groups.set(key, {key, location: entry.location, entries: [entry]});
  }
  return [...groups.values()].sort((a,b) => a.location.kind === b.location.kind
    ? a.key.localeCompare(b.key) : a.location.kind === 'planet' ? -1 : 1);
}
