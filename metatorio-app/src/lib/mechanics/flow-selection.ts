import type { DualVar } from '../runtime/types';
import type { ResourceId } from '../runtime/bindings';

/** Flow identity travels intact from the current row to the picker. */
export interface FlowSelection {
  title: string;
  initialFlow?: DualVar;
  respectAccessibility?: boolean;
  onSelectFlow: (flow: DualVar) => void;
}

export const flowTabs = [
  { id: "item", label: "物品" },
  { id: "virtual-science", label: "虚拟科研" },
  { id: "fluid", label: "流体" },
  { id: "entity", label: "实体" },
  { id: "resource", label: "扩展资源" },
  { id: "electricity", label: "电" },
  { id: "heat", label: "热" },
  { id: "rocket-slot", label: "火箭·堆叠" },
  { id: "rocket-weight", label: "火箭·重量" },
] as const;
export type FlowTab = (typeof flowTabs)[number]["id"];

/** Port keys are literal text, even if a component looks like a rich-text tag. */
export function matchesResource(resource: ResourceId, needle: string): boolean {
  return resource.id.toLowerCase().includes(needle) || resource.namespace.toLowerCase().includes(needle)
    || `v${resource.revision}`.includes(needle);
}

/** Only the controls which exist in this picker can be preselected.
 * A saved but unrepresentable reference must not select the first item. */
export function flowPreset(flow?: DualVar): {
  tab: FlowTab; name?: string; quality?: string; heat?: number;
} | undefined {
  if (typeof flow === 'object') {
    const material = flow.Item ?? flow.Entity;
    if (material) return { tab: flow.Item ? 'item' : 'entity', name: material.id, quality: material.quality };
    if (flow.Fluid) return { tab: 'fluid', name: flow.Fluid.name };
    if (flow.Resource) return { tab: 'resource' };
    if (flow.VirtualScience != null) return { tab: 'virtual-science', name: flow.VirtualScience };
    if (flow.HeatAt) return { tab: 'heat', heat: flow.HeatAt.temperature ?? undefined };
  }
  if (flow === 'Heat') return { tab: 'heat' };
  if (flow === 'Electricity') return { tab: 'electricity' };
  if (flow === 'RocketSlotCapacity') return { tab: 'rocket-slot' };
  if (flow === 'RocketWeightCapacity') return { tab: 'rocket-weight' };
}
