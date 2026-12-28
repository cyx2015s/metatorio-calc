import { gameCapabilities } from "./client";

type Discovery = Awaited<ReturnType<typeof gameCapabilities>>;

// The host installation is immutable during this desktop session. Read it
// once, before publishing the first document. Files cannot choose providers.
let installed = $state.raw<Discovery>([]);

export async function discoverGames() {
  installed = await gameCapabilities();
}

export function nativeGames() {
  return installed.filter(game => !!game.document);
}

export function factorioCapability(id: string) {
  return installed.find(game => game.id === "factorio")
    ?.capabilities.find(capability => capability.id === id);
}

// Dialogs that offer an explicit choice may open without a default.
// Actions that call a provider immediately must have one.
export function factorioSelectable(id: string) {
  const capability = factorioCapability(id);
  return !!capability && !capability.unavailable && capability.providers.length > 0;
}

export function factorioEnabled(id: string) {
  return factorioSelectable(id) && !!factorioCapability(id)?.default_provider;
}
