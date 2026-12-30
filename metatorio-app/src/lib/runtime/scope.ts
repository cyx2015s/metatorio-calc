import type { AppMessage_Deserialize } from "./bindings";
import type { AppMessage, ScopeAction } from "./types";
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
