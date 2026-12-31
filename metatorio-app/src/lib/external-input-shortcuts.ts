import { isEnergyFlow } from './dual-var.ts';
import { sourceKey } from './flow-key.ts';
import { rateFactor, rateUnit } from './target-rate.ts';
import { captureScope, scopeMessage, type ScopeAddress } from './runtime/scope.ts';
import type { EditGuard } from './runtime/store.svelte';
import type { AppMessage, DualVar, Resource, ProductionTable, Location, TimeScale } from './runtime/types';

/** Finite, internal per-second/per-watt cost. Never convert with display units. */
export const DISABLED_RESOURCE_PENALTY = 1e12;
export const FREE_ENERGY_FLOWS = ['Electricity', 'Heat'] as const;

interface Host {
  getFactory(scope: ScopeAddress): ProductionTable | null;
  send(message: AppMessage, expected?: EditGuard): Promise<unknown>;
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
  function priced(table: ProductionTable, resource: Resource, penalty: number) {
    const key = sourceKey(resource, table.default_location);
    return table.external_inputs.some(input => input.penalty === penalty && sourceKey(input, table.default_location) === key);
  }
  async function setPrices(resources: Resource[], penalty: number, expected?: EditGuard) {
    const current = host.getFactory(scope);
    if (!current) throw new Error('目标工厂已不存在');
    if (resources.every(resource => priced(current, resource, penalty))) return;
    const prices = resources.map(resource => ({resource, penalty}));
    await host.send(scopeMessage(scope, { 'external-input': { 'set-prices': { prices } } }), expected);
  }
  const energy = (location?: Location) => FREE_ENERGY_FLOWS.map(flow => ({flow, location: location ?? null}));
  return {
    setCost(resource: Resource, penalty: number, expected?: EditGuard) {
      return setPrices([resource], penalty, expected);
    },
    addFreeEnergy(location?: Location, expected?: EditGuard) {
      return setPrices(energy(location), 0, expected);
    },
    hasFreeEnergy(location?: Location) {
      const table = host.getFactory(scope);
      return !!table && energy(location).every(resource => priced(table, resource, 0));
    },
  };
}
