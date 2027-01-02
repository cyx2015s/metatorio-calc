import type { Component } from "svelte";
import { guardWindow } from "$lib/documents/exit.svelte";
import { commands, type ProcessEditor, type ProcessKey_Serialize as Key, type Value } from "$lib/runtime/bindings";
import { commands as plugins } from "$lib/runtime/plugin-bindings";
import { runtime } from "$lib/runtime/store.svelte";

// Capture the source, edit guard and destination at invocation, before any
// lazy import. A delayed chunk can never target a newly selected factory.
function bindWorksheet(source: ProcessEditor, focus?: Key) {
  const project = runtime.selectedProjectId;
  const factory = runtime.selectedScope;
  const pin = runtime.catalogPin;
  const index = runtime.catalogIndex;
  if (project == null || !pin || !index) return;
  const { provider, revision, label } = source;
  const guard = runtime.captureEdit(project);
  const target = factory?.id;
  return {
    label, focus, factory: factory?.name, qualities: index.qualities,
    query: (request: Value) => commands.queryProcessEditor(pin, provider, request),
    saveCompanion: () => plugins.saveCompanion(provider),
    track(review: () => { changed: boolean; busy: boolean }) {
      guardWindow(() => {
        const { changed, busy } = review();
        return { unsaved: changed ? [label + " · 未应用的草稿"] : [], writing: busy };
      });
    },
    async apply(input: Value | null, selection?: Key) {
      if (selection && target == null) throw new Error("请先选择要加入的工厂");
      const install: [number, Key] | undefined = selection && target != null ? [target, selection] : undefined;
      const plan = input == null ? null : { revision, input };
      await runtime.send({ scope: "project", action: { project, action: {
        "configure-processes": { provider, install, plan },
      } } }, guard);
    },
  };
}

export function openWorksheet(tool: ProjectEditor, focus?: Key) {
  const session = bindWorksheet(tool.source, focus);
  return session && { load: tool.load, session };
}

export function localize(kind: string, name: string) {
  return runtime.localizedName(kind, name) || name;
}

export type Worksheet = NonNullable<ReturnType<typeof bindWorksheet>>;
type Panel = Component<{ session: Worksheet; close: () => void }>;
export type ProjectEditor = { source: ProcessEditor; load: () => Promise<{default: Panel}> };

// Only known modules are compiled into the app. Neither a game dump nor a
// document can supply a path or executable markup.
const panels = new Map(Object.entries(import.meta.glob<{default: Panel}>("./*/Worksheet.svelte")));

export function projectEditors(sources: ProcessEditor[]): ProjectEditor[] {
  return sources.flatMap(source => {
    const load = panels.get(`./${source.provider}/Worksheet.svelte`);
    return load ? [{ source, load }] : [];
  });
}
