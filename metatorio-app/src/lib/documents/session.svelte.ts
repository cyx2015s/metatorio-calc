import { commands, events, type WorkspaceTabs_Serialize, type WorkspaceChangedEvent_Serialize } from "$lib/runtime/game-bindings";
import { desktopCommands } from "$lib/runtime/desktop-commands";

export const documents = desktopCommands(commands);
type Discovery = Awaited<ReturnType<typeof documents.gameCapabilities>>;

// The shell owns one projection. A later read supersedes earlier replies,
// even when a save only moved a binding and didn't edit a document.
let installed = $state.raw<Discovery>([]);
let snapshot = $state.raw<WorkspaceTabs_Serialize>({ editors: [], tabs: [] });
let issued = 0;
let accepted = 0;

export async function refreshTabs() {
  const request = ++issued;
  const current = await documents.workspaceTabs();
  if (request > accepted) {
    snapshot = current;
    accepted = request;
  }
  return snapshot;
}

export async function listenWorkspace(changed: (notice: WorkspaceChangedEvent_Serialize) => void) {
  const stop = await events.workspaceChanged.listen(({payload}) => changed(payload));
  try {
    [installed] = await Promise.all([documents.gameCapabilities(), refreshTabs()]);
    return stop;
  } catch (error) {
    stop();
    throw error;
  }
}

export function installedGame(id: string) {
  return installed.find(game => game.id === id);
}

export function hasEditor(game: string) {
  return snapshot.editors.includes(game);
}

export function gameTabs(game: string) {
  return snapshot.tabs.filter(t => t.game === game);
}

export function documentTab(game: string, id: number | string) {
  return snapshot.tabs.find(t => t.game === game && t.id === String(id));
}

export function nativeGames() {
  return installed.filter(game => !!game.document && !hasEditor(game.id));
}
