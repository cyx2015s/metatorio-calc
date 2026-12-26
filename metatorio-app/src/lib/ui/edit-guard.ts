import { runtime, type EditGuard } from "$lib/runtime/store.svelte.ts";
import type { DispatchResult, ProjectId } from "$lib/runtime/types";

export type EditControl = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
const drafts = new WeakMap<EditControl, EditGuard>();
const toggles = new WeakMap<HTMLInputElement, Promise<unknown>>();

/** Native checkboxes optimistically flip before change. A rejected edit has
 * no new snapshot to undo that flip. Only the latest request may restore it. */
export async function commitToggle(
  input: HTMLInputElement, read: () => boolean, write: (value: boolean) => Promise<unknown>,
) {
  if (!input.isConnected) return;
  const request = write(input.checked);
  toggles.set(input, request);
  await request.catch(() => {}); // Dispatch already reports the error.
  if (toggles.get(input) !== request) return;
  toggles.delete(input);
  if (input.isConnected) input.checked = read();
}

/** Call on focus only. An update from another window must not rebase a draft. */
export function beginEdit(input: EditControl, project: ProjectId): void {
  drafts.set(input, runtime.captureEdit(project));
}

/** Use native change as the single commit event. Some controls change without focus. */
export function editGuard(input: EditControl, project: ProjectId): EditGuard {
  return drafts.get(input) ?? runtime.captureEdit(project);
}

/** Refocusing can start a new draft containing the exact same text. */
export function sameEdit(input: EditControl, expected: EditGuard, raw: string): boolean {
  return input.isConnected && input.value === raw && (!drafts.has(input) || drafts.get(input) === expected);
}

/** A select or spinner can commit several edits without losing focus. Advance
 * only past our own confirmed write, never across an intervening refresh. */
export function continueEdit(
  input: EditControl,
  expected: EditGuard,
  raw: string,
  receipt: Pick<DispatchResult, "changed" | "revision">,
): void {
  if (!sameEdit(input, expected, raw)) return;
  if (!receipt.changed || receipt.revision !== expected.revision + 1) return;
  const next = runtime.captureEdit(expected.project);
  if (runtime.selectedProjectId === expected.project && next.session === expected.session
    && next.context_generation === expected.context_generation && next.revision === expected.revision + 1) {
    drafts.set(input, next);
  }
}
