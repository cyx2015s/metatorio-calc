<script lang="ts">
  import { cargoPartner, selectableSites } from "$lib/mechanics/locations";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import type { Location, PlanningPreferences, ProjectId } from "$lib/runtime/types";
  import LocationPicker from "./LocationPicker.svelte";

  type Links = NonNullable<PlanningPreferences["orbital_links"]>;
  let { project, saved, commit }: {
    project: ProjectId;
    saved: Links | null;
    commit: (value: Links | null, expected: EditGuard) => Promise<unknown>;
  } = $props();

  // The owner keys this editor. One guard covers a whole list change,
  // including both ends of a new link. A null draft value means automatic.
  let draft = $state.raw<{value: Links | null; expected: EditGuard; version: number}>();
  let saving = $state(false);
  const links = $derived(draft ? draft.value : saved);
  const connections = $derived(links ?? []);
  // A named platform can serve several planets within the same edit.
  const candidates = $derived(selectableSites(runtime.locations, runtime.sites, connections,
    runtime.settingsProject?.settings.connections));
  const stale = $derived(draft && draft.version !== runtime.publicationVersion);
  const blocked = $derived(saving || runtime.busy || runtime.autoPlanning);
  const local = $derived(runtime.settingsOwner.target != null);
  const overridden = $derived(runtime.selectedScope?.overrides?.some(o => o.field === "orbital_links"));
  const ground = $derived.by(() => {
    const site = runtime.locations.entries ?? runtime.defaultLocation;
    return site?.kind === "planet" ? site : runtime.locations.choices.find(p => site && cargoPartner(p, site))
      ?? runtime.locations.choices.find(p => p.kind === "planet");
  });

  function change(value: Links | null, expected?: EditGuard) {
    if (stale || blocked) return;
    draft = {value, expected: draft?.expected ?? expected ?? runtime.captureEdit(project),
      version: draft?.version ?? runtime.publicationVersion};
  }
  function add() {
    if (!ground) return;
    const site = runtime.locations.entries ?? runtime.defaultLocation;
    change([...connections, {ground, platform: site && cargoPartner(site, ground) ? site : {kind:"space"}}]);
  }
  async function apply() {
    if (!draft || stale || blocked) return;
    saving = true;
    try {
      if (await commit(draft.value, draft.expected)) draft = undefined;
    } finally { saving = false; }
  }
</script>

<details>
  <summary>自动货运 · {links === null ? "默认网络" : links.length ? `仅限 ${links.length} 条连接` : "不自动运货"}
    {#if draft} · 未应用{:else if local} · {overridden ? "本地覆盖" : "跟随项目"}{/if}
  </summary>
  <p>只影响自动规划新增的货运。默认网络只连接未命名的星球地面和公共太空。指定连接后，只允许列出的地面与平台双向运输。保留已有机制时，手动货运仍可使用。</p>
  {#if stale && !saving}
    <p role="alert">项目已更新，请重新读取后再编辑。</p>
  {:else}
    <fieldset disabled={blocked}>
      <div class="actions">
        <button class="btn" aria-pressed={links === null} onclick={() => change(null)}>默认网络</button>
        <button class="btn" aria-pressed={links?.length === 0} onclick={() => change([])}>不自动运货</button>
        <button class="btn" disabled={!ground} onclick={add}>+ 添加连接</button>
      </div>
      {#each connections as link, index (index)}
        <div class="link">
          <LocationPicker {project} {candidates} value={link.ground} partner={link.platform} label="连接地面" showName
            onChange={(ground: Location, expected: EditGuard) => change(connections.with(index, {...link, ground}), expected)} />
          <span>↔</span>
          <LocationPicker {project} {candidates} value={link.platform} partner={link.ground} label="连接平台" showName
            onChange={(platform: Location, expected: EditGuard) => change(connections.with(index, {...link, platform}), expected)} />
          <button class="icon-btn" aria-label="移除连接" onclick={() => change(connections.filter((_,i) => i !== index))}>×</button>
        </div>
      {/each}
    </fieldset>
    {#if !ground}<p>加载含星球的目录后可添加连接。</p>{/if}
  {/if}
  {#if draft}
    <div class="actions">
      <button class="btn ghost" disabled={saving} onclick={() => draft = undefined}>{stale ? "重新读取" : "放弃更改"}</button>
      <button class="btn primary" disabled={blocked || !!stale} onclick={apply}>应用货运设置</button>
    </div>
  {/if}
</details>

<style>
  details { min-width: 0; font-size: 12px; border-top: 1px solid var(--line); padding-top: 12px; }
  summary { cursor: pointer; font-weight: 600; }
  p { color: var(--muted); line-height: 1.55; }
  [role="alert"] { color: var(--warn); }
  fieldset { min-width: 0; padding: 0; margin: 0; border: none; }
  .actions { display: flex; gap: 5px; flex-wrap: wrap; margin-top: 8px; }
  .link { display: grid; grid-template-columns: 1fr auto 1fr auto; align-items: center; gap: 6px; margin-top: 8px; }
  button[aria-pressed="true"] { background: var(--accent-dim); border-color: var(--accent); }
</style>
