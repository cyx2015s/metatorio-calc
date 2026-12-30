import { isEnergyFlow } from './dual-var.ts';
import { locationKey } from './mechanics/located.ts';
import { rateFactor, rateUnit } from './target-rate.ts';
import { tableMessage } from './runtime/table-message.ts';
import {captureScope, type ScopeAddress} from './runtime/scope.ts';
import type { EditGuard } from './runtime/store.svelte';
import type { AppMessage, DualVar, ExternalInput, ProductionTable, Location, TimeScale } from './runtime/types';

/** Finite, internal per-second/per-watt cost. Never convert with display units. */
export const DISABLED_RESOURCE_PENALTY = 1e12;
export const FREE_ENERGY_FLOWS = ['Electricity', 'Heat'] as const;

interface Host {
  getFactory(scope: ScopeAddress): ProductionTable | null;
  send(message: AppMessage, expected?: EditGuard): Promise<unknown>;
}

// The two spellings refer to one purchase, but remain distinct heat balances.
export function sourceFlow(flow: DualVar): DualVar {
  return flow === 'HeatSupply' ? 'Heat' : flow;
}

export function sourceKey(flow: DualVar, location?: Location) {
  return JSON.stringify([locationKey(location), sourceFlow(flow)]);
}

export function displayedCost(flow: DualVar, penalty: number, scale: TimeScale) {
  const energy = isEnergyFlow(flow);
  const value = energy ? penalty * 1e6 : penalty / rateFactor(scale);
  // Keep an extreme but finite price editable in its original unit.
  if (!Number.isFinite(value) || (penalty !== 0 && value === 0)) {
    return { value: penalty, unit: energy ? '每 W' : '每 1/s', internal: true };
  }
  return { value, unit: energy ? '每 MW' : '每 1' + rateUnit(scale), internal: false };
}

export function internalCost(flow: DualVar, value: number, scale: TimeScale): number | null {
  const cost = isEnergyFlow(flow) ? value / 1e6 : value * rateFactor(scale);
  if (!Number.isFinite(cost) || value < 0 || (value > 0 && cost === 0)) return null;
  return cost;
}

/** One atomic update per user intent. Only explicitly setting a price may replace an existing one. */
export function createExternalInputShortcuts(host: Host, scope: ScopeAddress) {
  scope = captureScope(scope);
  const priced = (inputs: ExternalInput[], flow: DualVar, penalty: number, location?: Location) => {
    const key = sourceKey(flow, location);
    return inputs.some(input => input.penalty === penalty && sourceKey(input.flow, input.location) === key);
  };
  async function setPrices(flows: readonly DualVar[], penalty: number, location?: Location, expected?: EditGuard) {
    const current = host.getFactory(scope);
    if (!current) throw new Error('目标工厂已不存在');
    if (scope.target.universe != null && !location) throw new Error('宇宙外供需要指定地点');
    if (flows.every(flow => priced(current.external_inputs, flow, penalty, location))) return;
    await host.send(tableMessage(scope, at => ({
      'external-input': { 'set-prices': { prices: flows.map(flow => ({ flow: at(flow, location), penalty })) } },
    })), expected);
  }
  return {
    setCost(flow: DualVar, penalty: number, location?: Location, expected?: EditGuard) {
      return setPrices([flow], penalty, location, expected);
    },
    addFreeEnergy(location?: Location, expected?: EditGuard) {
      return setPrices(FREE_ENERGY_FLOWS, 0, location, expected);
    },
    hasFreeEnergy(location?: Location) {
      const inputs = host.getFactory(scope)?.external_inputs ?? [];
      return FREE_ENERGY_FLOWS.every(flow => priced(inputs, flow, 0, location));
    },
  };
}
