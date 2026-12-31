import type { AnalysisScope, AppMessage_Deserialize, Resource_Serialize } from "./bindings";
import type { AppMessage, DualVar, Location, ScopeAction } from "./types";
import type { runtime } from "./store.svelte";

// Use the actual edit destination for navigation, asynchronous lookups
// and commands. A factory and a universe may have the same numeric ID.
type Edit = Extract<AppMessage_Deserialize, { scope: "edit" }>["action"];
export type ScopeAddress = Readonly<Pick<Edit, "project" | "target">>;

export function captureScope({project, target}: ScopeAddress): ScopeAddress {
  return Object.freeze({ project, target: Object.freeze({...target}) });
}

export function validScope(target: AnalysisScope): boolean {
  if (!target || typeof target !== "object" || Object.keys(target).length !== 1) return false;
  const id = target.factory ?? target.universe;
  return id != null && Number.isSafeInteger(id) && id >= 0;
}

export function sameScope(left: AnalysisScope | null, right: AnalysisScope | null) {
  return left === right || (!!left && !!right &&
    left.factory === right.factory && left.universe === right.universe);
}

export function isSelectedScope({project, target}: ScopeAddress,
  host: Pick<typeof runtime, "selectedProjectId" | "selectedTarget">) {
  return project === host.selectedProjectId && sameScope(target, host.selectedTarget);
}

export function scopeMessage({project, target}: ScopeAddress, action: ScopeAction): AppMessage {
  return { scope: "edit", action: { project, target, action } };
}

/** A missing or extra site cannot be repaired by consulting the currently selected tab. */
export function scopeResource({target}: ScopeAddress, flow: DualVar, location?: Location): Resource_Serialize {
  if (target.universe != null && !location) throw Error("宇宙工厂的流需要指定地点");
  if (target.factory != null && location) throw Error("普通工厂的流不能指定地点");
  return { flow, location: location ?? null };
}
