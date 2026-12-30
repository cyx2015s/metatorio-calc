import { commands } from "$lib/runtime/game-bindings";
import { desktopCommands } from "$lib/runtime/desktop-commands";

export const documents = desktopCommands(commands);
type Discovery = Awaited<ReturnType<typeof documents.gameCapabilities>>;

// Once per window. The workspace and standalone tools use the same registry,
// but document operations do not need a workspace or its selected providers.
let installed = $state.raw<Discovery>([]);

export async function loadGames() {
  installed = await documents.gameCapabilities();
}

export function installedGame(id: string) {
  return installed.find(game => game.id === id);
}

export function nativeGames() {
  return installed.filter(game => !!game.document);
}
