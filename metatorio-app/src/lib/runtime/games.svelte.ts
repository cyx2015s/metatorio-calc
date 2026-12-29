import { SvelteMap } from "svelte/reactivity";
import { gameCapabilities } from "./client";

type Discovery = Awaited<ReturnType<typeof gameCapabilities>>;

// The host installation is immutable during this desktop session. Read it
// once, before publishing the first document. Files cannot choose providers.
let installed = $state.raw<Discovery>([]);
// Window-local display choices, never serialized into a project.
const choices = new SvelteMap<string, string>();

export async function discoverGames() {
  installed = await gameCapabilities();
  choices.clear();
}

export function nativeGames() {
  return installed.filter(game => !!game.document);
}

// An explicit-only service must not silently select its first provider.
// Pass a local selection for panels whose choice belongs to a specific report.
export function factorioService(id: string, local: string | null = choices.get(id) ?? null) {
  const capability = installed.find(game => game.id === "factorio")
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
