import type { AppMessage_Deserialize, Resource_Serialize } from "./bindings";
import type { AppMessage, DualVar, Location, ScopeAction } from "./types";
import type { runtime } from "./store.svelte";

// Use the actual edit destination for navigation, asynchronous lookups
// and commands. A factory and a universe may have the same numeric ID.
type Edit = Extract<AppMessage_Deserialize, { scope: "edit" }>["action"];
export type ScopeAddress = Readonly<Pick<Edit, "project" | "target">>;

export function captureScope({project, target}: ScopeAddress): ScopeAddress {
  return Object.freeze({ project, target: Object.freeze({...target}) });
}

export function isSelectedScope({project, target}: ScopeAddress,
  host: Pick<typeof runtime, "selectedProjectId" | "selectedFactoryId" | "selectedUniverseId">) {
  return project === host.selectedProjectId && (target.universe != null
    ? target.universe === host.selectedUniverseId
    : target.factory === host.selectedFactoryId);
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
