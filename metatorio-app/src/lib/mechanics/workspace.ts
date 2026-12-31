import type { Resource, MechanicEntry, MechanicSolution } from '../runtime/types';
import type { MechanicActions } from './actions';
import type { MechanicWorkspaceState } from './workspace.svelte';
import type { MechanicScrollState } from './view-scroll';

/** View preferences are frontend state, separate from factory data and undo history. */
export type MechanicViewMode = 'list' | 'network';
export const DEFAULT_MECHANIC_VIEW: MechanicViewMode = 'list';
export type MechanicSolutionMap = ReadonlyMap<number, MechanicSolution>;
export type FlowTraceMode = 'producers' | 'consumers' | 'network' | 'suggest';
export type FlowTraceHandler = (resource: Resource, mode: FlowTraceMode, mechanicId?: number) => void;

export function flowTraceActions(trace: FlowTraceHandler, resource: Resource, canSuggest: boolean) {
  return [
    { label: '筛选产出机制', run: () => trace(resource, 'producers') },
    { label: '筛选消耗机制', run: () => trace(resource, 'consumers') },
    { label: '在网络中定位', run: () => trace(resource, 'network') },
    ...(canSuggest ? [{ label: '查看建议', run: () => trace(resource, 'suggest') }] : []),
  ];
}

export interface MechanicFocusRequest {
  mechanicId?: number;
  resource?: Resource;
  targetView?: 'list' | 'network';
  seq: number;
}
export interface FlowTraceRequest {
  resource: Resource;
  side: 'input' | 'output';
  seq: number;
}

/** Shared view contract. Aggregation and layout remain renderer-specific. */
export interface MechanicViewProps {
  entries: MechanicEntry[];
  solutions: MechanicSolutionMap;
  solved: boolean;
  actions: MechanicActions;
  workspace: MechanicWorkspaceState;
  scrollState: MechanicScrollState;
}
