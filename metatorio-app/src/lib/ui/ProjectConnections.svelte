<script lang="ts">
  import { diagnosticFrom } from "$lib/diagnostic";
  import { locationKey, locationLabel, placeKey } from "$lib/mechanics/located";
  import { selectableSites } from "$lib/mechanics/locations";
  import { idLabel } from "$lib/resource-id";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import type { Location, ProjectDocument, ResourceId } from "$lib/runtime/types";
  import LocationPicker from "./LocationPicker.svelte";

  let { project, onNotice }: {
    project: ProjectDocument;
    onNotice: (message: string, tone: "warn") => void;
  } = $props();

  const edges = $derived(project.settings.connections ?? []);
  const relations = $derived(new Map(runtime.catalogIndex?.relations?.map(r => [placeKey(r.id), r] as const)));
  const sites = $derived(selectableSites(runtime.locations, runtime.sites, project.planning?.orbital_links ?? [], edges));
  const label = (location: Location) => locationLabel(location, (kind, name) => runtime.localizedName(kind, name));
  function choices(required?: ResourceId) {
    if (!required) return sites;
    const key = placeKey(required);
    return sites.filter(site => {
      const place = runtime.place(site);
      return place && placeKey(place.class) === key;
    });
  }

  // A single edit, guarded from the first click, replaces both endpoints.
  let draft = $state.raw<{
    index: number; relation: ResourceId; from?: Location; to?: Location;
    expected: EditGuard; version: number;
  }>();
  let saving = $state(false);
  const blocked = $derived(saving || runtime.busy || runtime.autoPlanning);
  const stale = $derived(draft && draft.version !== runtime.publicationVersion);
  const relation = $derived(draft && relations.get(placeKey(draft.relation)));
  const origins = $derived(choices(relation?.from_class));
  const destinations = $derived(choices(relation?.to_class));
  const loop = $derived(draft?.from && locationKey(draft.from) === locationKey(draft.to));

  function begin(index: number) {
    const edge = edges[index];
    const id = edge?.relation ?? runtime.catalogIndex?.relations?.[0]?.id;
    if (!id) return;
    draft = { index, relation: id, from: edge?.from, to: edge?.to,
      expected: runtime.captureEdit(project.id), version: runtime.publicationVersion };
  }

  async function write(value: typeof edges, expected: EditGuard) {
    if (blocked || stale) return;
    saving = true;
    try {
      await runtime.setValue({ field: "connections", value }, expected);
      draft = undefined;
    } catch (error) {
      onNotice(diagnosticFrom(error).message, "warn");
    } finally {
      saving = false;
    }
  }

  function apply() {
    if (!draft?.from || !draft.to || !relation || loop) return;
    const value = edges.slice();
    value[draft.index] = { relation: relation.id, from: draft.from, to: draft.to };
    void write(value, draft.expected);
  }
</script>

<p>每条连接只允许沿箭头方向通行。反向通行需单独添加。</p>
{#each edges as edge, i (i)}
  {@const type = relations.get(placeKey(edge.relation))}
  <div class="edge">
    <button class="btn" disabled={blocked || !!draft || !type} title={idLabel(edge.relation)} onclick={() => begin(i)}>
      <strong>{type?.title ?? idLabel(edge.relation)}</strong>
      <span>{label(edge.from)} → {label(edge.to)}</span>
    </button>
    <button class="icon-btn" aria-label="移除工程连接" disabled={blocked || !!draft}
      onclick={() => write(edges.filter((_, pos) => pos !== i), runtime.captureEdit(project.id))}>×</button>
  </div>
{/each}
{#if draft}
  {#if stale && !saving}
    <p role="alert">项目已更新，请重新编辑连接。</p>
  {:else}
    <fieldset disabled={blocked}>
      <label>连接类型
        <select value={placeKey(draft.relation)} onchange={event => {
          const next = relations.get(event.currentTarget.value);
          if (draft && next) draft = { ...draft, relation: next.id, from: undefined, to: undefined };
        }}>
          {#each relations as [key, option] (key)}
            <option value={key} title={idLabel(option.id)}>{option.title}</option>
          {/each}
        </select>
      </label>
      <div>起点
        <LocationPicker project={project.id} explicit showName label="连接起点" candidates={origins} value={draft.from}
          onChange={(from: Location | undefined) => { if (draft) draft = { ...draft, from }; }} />
      </div>
      <div>终点
        <LocationPicker project={project.id} explicit showName label="连接终点" candidates={destinations} value={draft.to}
          onChange={(to: Location | undefined) => { if (draft) draft = { ...draft, to }; }} />
      </div>
      {#if loop}<p role="alert">请选择不同的起点和终点。</p>
      {:else if !origins.length || !destinations.length}<p>目录中缺少符合此连接类型的地点。</p>{/if}
    </fieldset>
  {/if}
  <div class="actions">
    <button class="btn" disabled={saving} onclick={() => draft = undefined}>{stale ? "重新读取" : "取消"}</button>
    <button class="btn primary" disabled={blocked || !!stale || !draft.from || !draft.to || !!loop || !relation}
      onclick={apply}>应用连接</button>
  </div>
{:else if relations.size}
  <button class="btn block" disabled={blocked} onclick={() => begin(edges.length)}>+ 添加工程连接</button>
{/if}

<style>
  p { color: var(--muted); font-size: 12px; line-height: 1.5; }
  p[role="alert"] { color: var(--warn); }
  .edge, .actions, fieldset > div { display: flex; align-items: center; gap: 8px; }
  .edge { margin-bottom: 6px; }
  .edge .btn { flex: 1; display: grid; text-align: left; white-space: normal; overflow-wrap: anywhere; height: auto; }
  fieldset { min-width: 0; border: 0; padding: 0; margin: 0 0 8px; display: grid; gap: 8px; }
  select { width: 100%; margin-top: 4px; }
</style>
