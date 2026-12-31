import type { DualVar, FlowTarget, Location, Resource } from './runtime/types';
import { locationKey } from './mechanics/located.ts';
import { dimensionKey } from './resource-id.ts';

export type ResourceRow = Pick<FlowTarget, "flow" | "location" | "dimensions"> | Resource;

/** Pass the table default for physical reads only. Edits preserve inherited coordinates. */
export function resourceOf({flow, location, dimensions}: ResourceRow, ambient?: Location): Resource {
  return {flow, location: location ?? ambient ?? null, ...(dimensions?.length ? {dimensions} : {})};
}

/** 稳定的流对象身份键；品质与温度作为可选细化条件。 */
export function flowObjectKey(flow: DualVar): string {
  if (typeof flow === 'string') return flow;
  if (flow.Resource) {
    const { namespace, id, revision } = flow.Resource;
    return JSON.stringify(['Resource', namespace, id, revision]);
  }
  const [kind, value] = Object.entries(flow)[0];
  if (kind === 'Item' || kind === 'Entity') return JSON.stringify([kind, (value as {id: string}).id]);
  if (kind === 'Fluid' || kind === 'Pollution' || kind === 'Custom') return JSON.stringify([kind, (value as {name: string}).name]);
  if (kind === 'VirtualScience') return JSON.stringify([kind, value]);
  // Compare sets even for a draft that the Rust reader has not normalized yet.
  if (kind === 'ItemFuel' || kind === 'ItemFuelSupply') {
    const fuel = value as {category: string[]; has_burnt_result?: boolean};
    const ids = fuel.category;
    const categories = ids.every((id, i) => i === 0 || ids[i-1] < id) ? ids : [...new Set(ids)].sort();
    return JSON.stringify([kind, categories, !!fuel.has_burnt_result]);
  }
  return JSON.stringify(flow);
}

/** Exact Rust balance identity. A filter may omit a grade or temperature,
 * but a price, movement, target or graph port never can. */
export function exactFlowKey(flow: DualVar): string {
  if (typeof flow === 'string') return flow;
  if (flow.Item) return JSON.stringify(['Item', flow.Item.id, flow.Item.quality]);
  if (flow.Entity) return JSON.stringify(['Entity', flow.Entity.id, flow.Entity.quality]);
  if (flow.Fluid) return JSON.stringify(['Fluid', flow.Fluid.name, flow.Fluid.temperature]);
  return flowObjectKey(flow);
}

export function balanceKey({flow, location, dimensions}: ResourceRow, ambient?: Location): string {
  const site = location ?? ambient;
  if (dimensions?.length) {
    return JSON.stringify([locationKey(site), exactFlowKey(flow), dimensionKey(dimensions)]);
  }
  return site ? JSON.stringify([locationKey(site), exactFlowKey(flow)]) : exactFlowKey(flow);
}

// The two spellings refer to one purchase, but remain distinct heat balances.
export function sourceFlow(flow: DualVar): DualVar {
  return flow === 'HeatSupply' ? 'Heat' : flow;
}

export function purchasePort(flow: DualVar): DualVar {
  return flow === 'Heat' ? 'HeatSupply' : flow;
}

export function sourceKey(resource: ResourceRow, ambient?: Location) {
  return balanceKey(resource.flow === 'HeatSupply' ? {...resource, flow: 'Heat'} : resource, ambient);
}
