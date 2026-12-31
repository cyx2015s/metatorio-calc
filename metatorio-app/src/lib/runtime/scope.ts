import type { FactoryId, AppMessage_Deserialize } from "./bindings";
import type { AppMessage, ScopeAction } from "./types";
import type { runtime } from "./store.svelte";

type Edit = Extract<AppMessage_Deserialize, { scope: "edit" }>["action"];
export type ScopeAddress = Readonly<Pick<Edit, "project" | "target">>;

export function captureScope({project, target}: ScopeAddress): ScopeAddress {
  return Object.freeze({ project, target });
}

export function validScope(target: FactoryId): boolean {
  return Number.isSafeInteger(target) && target >= 0;
}

export function isSelectedScope({project, target}: ScopeAddress,
  host: Pick<typeof runtime, "selectedProjectId" | "selectedTarget">) {
  return project === host.selectedProjectId && target === host.selectedTarget;
}

export function scopeMessage({project, target}: ScopeAddress, action: ScopeAction): AppMessage {
  return { scope: "edit", action: { project, target, action } };
}
