import type { ExpandedFlow, RowPreview } from '../mechanic-filter';
import type { ModuleConfig, ResourceBalance, SolarBalance } from '../runtime/types';
import { installedModules } from './inventory.ts';
import type { ActiveMechanic } from './bom';
import { isHeatFlow } from '../dual-var.ts';
import { locationKey } from './located.ts';
import type { MechanicSolutionMap } from './workspace';
import type { Location } from '../runtime/types';
import { displayRates, physicalFlows } from './rates.ts';
import { balanceKey } from '../flow-key.ts';
import { rateMagnitude } from '../flow-rate.ts';

export type EnergySummary = ReturnType<typeof summarizeEnergy>;

export function watts(value: number) {
  return rateMagnitude('Electricity', value, 'seconds');
}

export function signedWatts(value: number) {
  return (value < 0 ? '−' : value > 0 ? '+' : '') + watts(value);
}

/** 只读取求解返回的机制净流。转换已入账，采购和处置在交易明细另列。 */
export function summarizeEnergy(rows: readonly ResourceBalance[]) {
  const byPort = new Map<string, ExpandedFlow & {key: string}>();
  let pollution = 0;
  for (const {resource, amount} of rows) {
    const {location, flow, dimensions} = resource;
    if (!Number.isFinite(amount) || !amount) continue;
    if (flow !== 'Electricity' && !isHeatFlow(flow)) {
      if (typeof flow === 'object' && 'Pollution' in flow) pollution++;
      continue;
    }
    // HeatSupply、Heat 和各 HeatAt 是不同的守恒行。保留原始温度精度。
    const key = balanceKey(resource);
    const existing = byPort.get(key);
    if (existing) existing.amount += amount;
    else byPort.set(key, {key, location: location ?? undefined, flow, amount, ...(dimensions && {dimensions})});
  }
  const ports = [...byPort.values()].filter(row => row.amount !== 0);
  let supply = 0, demand = 0;
  const electricity: number[] = [], heat: number[] = [];
  for (const {flow, amount} of ports) {
    if (flow === 'Electricity') {
      electricity.push(amount);
      if (amount > 0) supply += amount;
      else demand -= amount;
    } else heat.push(amount);
  }
  const parts = [];
  if (electricity.length) parts.push(electricity.length > 1 ? `电 ${electricity.length} 处` : `电 ${signedWatts(electricity[0])}`);
  if (heat.length) parts.push(heat.length > 1 ? `热 ${heat.length} 项` : `热 ${signedWatts(heat[0])}`);
  if (pollution) parts.push(`污染 ${pollution}`);
  return {ports, supply, demand, summary:parts.join(' · ')};
}

/** 按本次解的折算用量估计设备功率，与外部边界分开。缺失的预览不等于零。 */
export function summarizePreviews(entries: readonly ActiveMechanic[], previews: readonly (RowPreview | null)[],
  loads?: MechanicSolutionMap, home?: Location) {
  const crossings = new Map<number, ExpandedFlow[]>();
  const solar: Record<number, SolarBalance> = {};
  const installed: Record<number, ModuleConfig> = {};
  let generated = 0, consumed = 0, missing = 0, restricted = 0;
  for (const [i, entry] of entries.entries()) {
    const preview = previews[i];
    const expanded = preview && physicalFlows(preview);
    if (!preview || !expanded) { missing++; continue; }
    const ports = displayRates(expanded, entry, loads?.get(entry.id));
    const site = entry.location ?? home;
    if (ports.some(p => p.location && locationKey(p.location) !== locationKey(site))) {
      crossings.set(entry.id, ports.map(p => ({
        ...p, location:p.location ?? site, amount:p.amount * entry.amount,
      })));
    }
    if (preview.solar) solar[entry.id] = preview.solar;
    if (preview.reception) restricted++;
    const saved = entry.mechanic.modules;
    if (saved) installed[entry.id] = installedModules(saved, preview.reception);
    let incomplete = false;
    for (const {flow, amount} of ports) {
      if (flow !== 'Electricity') continue;
      const power = amount * entry.amount;
      if (!Number.isFinite(power)) incomplete = true;
      else if (power > 0) generated += power;
      else consumed -= power;
    }
    if (incomplete) missing++;
  }
  return {solar, installed, generated, consumed, missing, restricted, crossings};
}
