import type { Component } from "svelte";
import type { ProcessEditor, ProcessKey_Serialize as Key } from "$lib/runtime/bindings";

type Panel = Component<{source:ProcessEditor; focus?:Key; close:()=>void}>;
// The build only packages known UI modules. The active game catalog
// supplies provider IDs, never a path, a script or executable markup.
const panels = new Map(Object.entries(import.meta.glob<{default:Panel}>("./*/Worksheet.svelte")));

export function projectEditors(sources:ProcessEditor[]) {
  return sources.flatMap(source => {
    const load = panels.get(`./${source.provider}/Worksheet.svelte`);
    return load ? [{source, load}] : [];
  });
}
export type ProjectEditor = ReturnType<typeof projectEditors>[number] & { focus?: Key };
