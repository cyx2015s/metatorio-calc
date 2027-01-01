import { commands, events, type WorkspaceTabs_Serialize, type WorkspaceChangedEvent_Serialize } from "$lib/runtime/game-bindings";
import { desktopCommands } from "$lib/runtime/desktop-commands";

import { Resource } from "@tauri-apps/api/core";
import type { ChosenDocument, GameDocumentTicket_Serialize as Ticket, TabStamp_Deserialize } from "$lib/runtime/game-bindings";

export const documents = desktopCommands(commands);
export type OpenRequest = Awaited<ReturnType<typeof documents.takeOpenRequests>>[number];

export function discard(file?: ChosenDocument | null) {
  if (file) void new Resource(file.file).close().catch(() => {});
}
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

export async function listenWorkspace(
  changed: (notice: WorkspaceChangedEvent_Serialize) => void,
  requested: (error: string | null) => void,
) {
  const stop = await events.workspaceChanged.listen(({payload}) => changed(payload));
  let stopRequests: (() => void) | undefined;
  function dispose() { stop(); stopRequests?.(); }
  try {
    stopRequests = await events.documentsRequested.listen(({payload}) => requested(payload));
    [installed] = await Promise.all([documents.gameCapabilities(), refreshTabs()]);
    return dispose;
  } catch (error) {
    dispose();
    throw error;
  }
}

export function documentReaders() {
  return installed.filter(game => !!game.document || hasEditor(game.id));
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

// Use the exact publication behind a confirmation, even if a later
// notification moves or saves this tab while a native dialog is open.
export function stamp({game, id, session, modified, file}: Ticket): TabStamp_Deserialize {
  return {game, id, session, modified, binding: file?.binding ?? null};
}

export function saveTab(tab: Ticket, saveAs = false, close = false) {
  return documents.persistTab(stamp(tab), saveAs || !tab.file || tab.file.protected, close);
}

export function closeTab(tab: Ticket) {
  return documents.closeTab(stamp(tab));
}

export function sheetTabs() {
  return snapshot.tabs.filter(tab => !hasEditor(tab.game));
}

export function nativeGames() {
  return installed.filter(game => !!game.document && !hasEditor(game.id));
}
