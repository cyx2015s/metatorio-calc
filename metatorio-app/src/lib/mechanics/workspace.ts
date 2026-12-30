import type { DualVar, Location, MechanicEntry } from '../runtime/types';
import type { MechanicLoad } from './rates';
import type { MechanicActions } from './actions';
import type { MechanicWorkspaceState } from './workspace.svelte';
import type { MechanicScrollState } from './view-scroll';

/** View preferences are frontend state, separate from factory data and undo history. */
export type MechanicViewMode = 'list' | 'network';
export const DEFAULT_MECHANIC_VIEW: MechanicViewMode = 'list';
export type MechanicSolutionMap = ReadonlyMap<number, MechanicLoad>;
export type FlowTraceMode = 'producers' | 'consumers' | 'network' | 'suggest';
export type FlowTraceHandler = (flow: DualVar, mode: FlowTraceMode, location?: Location, mechanicId?: number) => void;

export function flowTraceActions(trace: FlowTraceHandler, flow: DualVar, location: Location | undefined, canSuggest: boolean) {
  return [
    { label: '筛选产出机制', run: () => trace(flow, 'producers', location) },
    { label: '筛选消耗机制', run: () => trace(flow, 'consumers', location) },
    { label: '在网络中定位', run: () => trace(flow, 'network', location) },
    ...(canSuggest ? [{ label: '查看建议', run: () => trace(flow, 'suggest', location) }] : []),
  ];
}

export interface MechanicFocusRequest {
  mechanicId?: number;
  flow?: DualVar;
  location?: Location;
  targetView?: 'list' | 'network';
  seq: number;
}
export interface FlowTraceRequest {
  flow: DualVar;
  location?: Location;
  side: 'input' | 'output';
  seq: number;
}

/** Shared view contract. Aggregation and layout remain renderer-specific. */
export interface MechanicViewProps {
  project: number;
  factory: number;
  entries: MechanicEntry[];
  solutions: MechanicSolutionMap;
  solved: boolean;
  actions: MechanicActions;
  workspace: MechanicWorkspaceState;
  scrollState: MechanicScrollState;
}
