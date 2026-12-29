import { SvelteMap } from "svelte/reactivity";
import { gameCapabilities, workspaceMounted } from "./client";

type Discovery = Awaited<ReturnType<typeof gameCapabilities>>;
type Desktop = Awaited<ReturnType<typeof workspaceMounted>>;

// The host installation is immutable during this desktop session. Read it
// once, before publishing the first document. Files cannot choose providers.
let installed = $state.raw<Discovery>([]);
let desktop = $state.raw<Desktop | null>(null);
// Window-local display choices, never serialized into a project.
const choices = new SvelteMap<string, string>();

export async function discoverDesktop() {
  const mount = await workspaceMounted();
  if (typeof mount?.workspace !== "boolean" || typeof mount?.blueprint !== "boolean") {
    throw new Error("宿主未返回有效的工作区状态");
  }
  desktop = mount;
  return mount.workspace;
}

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
  // The project editor has a dedicated blueprint dialog. A generic document
  // provider remains callable through nativeGames() without that adapter.
  const supported = id !== "blueprint" || desktop?.blueprint;
  const providers = supported && capability && !capability.unavailable ? capability.providers : [];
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
