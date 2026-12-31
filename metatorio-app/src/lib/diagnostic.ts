import type { RuntimeDiagnostic, DualVar, Resource } from './runtime/types';
import { presentFlow } from './dual-var.ts';
import type { Localize } from './display-labels';
import { validLocation } from './mechanics/located.ts';

function displayableFlow(flow: unknown): flow is DualVar {
  if (typeof flow === 'string') return true;
  if (!flow || typeof flow !== 'object' || Object.keys(flow).length !== 1) return false;
  const [kind, value] = Object.entries(flow)[0];
  if (kind === 'VirtualScience') return typeof value === 'string';
  if (!value || typeof value !== 'object') return false;
  if (kind === 'HeatAt') return Number.isFinite(value.temperature);
  if (kind === 'Resource') return typeof value.namespace === 'string' && typeof value.id === 'string' && Number.isInteger(value.revision);
  if (kind === 'Item' || kind === 'Entity') return typeof value.id === 'string' && typeof value.quality === 'string';
  if (kind === 'Fluid') return typeof value.name === 'string' && Array.isArray(value.temperature) && value.temperature.length === 2 && value.temperature.every(Number.isFinite);
  if (kind === 'Custom' || kind === 'Pollution') return typeof value.name === 'string';
  if (kind === 'FluidHeat' || kind === 'FluidFuel') return typeof value.filter === 'string';
  if (kind === 'ItemFuel' || kind === 'ItemFuelSupply') return Array.isArray(value.category) && value.category.every((category: unknown) => typeof category === 'string');
  return false;
}

function resources(value: unknown): Resource[] {
  if (!Array.isArray(value)) return [];
  return value.filter(row => {
    if (!row || !displayableFlow(row.flow)) return false;
    return row.location === null || validLocation(row.location);
  });
}

/** Legacy infrastructure errors may still be strings; never parse their text for IDs. */
export function diagnosticFrom(error: unknown): RuntimeDiagnostic {
  if(typeof error==='string'&&error.startsWith('{')){try{const parsed=JSON.parse(error);if(typeof parsed.code==='string'&&typeof parsed.message==='string')error=parsed;}catch{}}
  const record = error && typeof error === 'object' ? error as Partial<RuntimeDiagnostic> : {};
  return {
    code: typeof record.code === 'string' ? record.code : 'operation-failed',
    ...(typeof record.reason === 'string' ? { reason: record.reason } : {}),
    message: typeof record.message === 'string' ? record.message : String(error),
    no_provider: resources(record.no_provider),
    no_consumer: resources(record.no_consumer),
    flows: Array.isArray(record.flows) ? record.flows.filter(displayableFlow) : [],
  };
}

/** Only a proved conflict without more actionable evidence gets a generic hint. */
export function isUnexplainedInfeasibility(diagnostic: RuntimeDiagnostic | null): boolean {
  if (diagnostic?.code !== 'auto-plan-not-solved' || diagnostic.reason !== 'infeasible') return false;
  return !diagnostic.no_provider.length && !diagnostic.no_consumer.length && !diagnostic.flows.length;
}

/** Copy/export retains both localized meaning and a lossless, searchable identity. */
export function diagnosticText(diagnostic: RuntimeDiagnostic, localize: Localize): string {
  const lines = [diagnostic.message];
  for (const [label, rows] of [['无供给', diagnostic.no_provider], ['无消耗', diagnostic.no_consumer]] as const) {
    for (const row of rows) lines.push(`${label}：${presentFlow(row.flow, localize).description} · ${JSON.stringify(row)}`);
  }
  for (const flow of diagnostic.flows) lines.push(`关联对象：${presentFlow(flow, localize).description} · ${JSON.stringify(flow)}`);
  return lines.join('\n');
}
