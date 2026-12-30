import { SvelteMap } from "svelte/reactivity";
import { workspaceMounted } from "./client";
import { installedGame, loadGames } from "$lib/documents/session.svelte";
export { nativeGames } from "$lib/documents/session.svelte";

// Window-local display choices, never serialized into a project.
const choices = new SvelteMap<string, string>();

export async function discoverDesktop() {
  const mounted = await workspaceMounted();
  if (typeof mounted !== "boolean") {
    throw new Error("宿主未返回有效的工作区状态");
  }
  return mounted;
}

export async function discoverGames() {
  await loadGames();
  choices.clear();
}

// An explicit-only service must not silently select its first provider.
// Pass a local selection for panels whose choice belongs to a specific report.
export function factorioService(id: string, local: string | null = choices.get(id) ?? null) {
  const capability = installedGame("factorio")
    ?.capabilities.find(capability => capability.id === id);
  const providers = capability && !capability.unavailable ? capability.providers : [];
  const selected = providers.find(p => p.id === (local ?? capability?.default_provider));
  const offerChoice = providers.length > 1 || (providers.length > 0 && !capability?.default_provider);
  return { providers, selected, offerChoice };
}

export function chooseReferenceProvider(id: string, provider: string) {
  if (factorioService(id, provider).selected) choices.set(id, provider);
}

// Explicit selection and immediate actions have different requirements.
export function factorioSelectable(id: string) {
  return factorioService(id, null).providers.length > 0;
}

export function factorioEnabled(id: string) {
  return !!factorioService(id, null).selected;
}
