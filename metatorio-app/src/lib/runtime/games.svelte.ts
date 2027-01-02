import { SvelteMap } from "svelte/reactivity";
import { installedGame } from "$lib/documents/session.svelte";

// Window-local display choices, never serialized into a project.
const choices = new SvelteMap<string, string>();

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

export function processSource(source: {provider:string;revision:number}) {
  return factorioService("processes",source.provider).selected?.label ??
    `${source.provider} @${source.revision}`;
}
