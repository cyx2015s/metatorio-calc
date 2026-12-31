<script lang="ts">
  import { resourceOf } from "$lib/flow-key";
  import { idParts, idLabel, dimensionLabel } from "$lib/resource-id";
  import type { DimensionValue, FlowTarget, Location, ProjectId, Resource } from "$lib/runtime/types";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import LocationPicker from "./LocationPicker.svelte";
  import SecondaryMenu from "./SecondaryMenu.svelte";

  let { project, row, label, onChange }: {
    project: ProjectId;
    row: Pick<FlowTarget, "flow" | "location" | "dimensions">;
    label: string;
    onChange: (value: Resource, expected: EditGuard) => void;
  } = $props();

  const catalog = $derived(runtime.catalogIndex?.dimensions ?? []);
  const selected = $derived(row.dimensions ?? []);
  const axisKey = (value: DimensionValue) => JSON.stringify(idParts(value.axis));
  const axes = $derived.by(() => {
    const axes = new Map<string, {name: string; members: Set<string>}>();
    // An older document may still refer to a member the current mod no longer offers.
    for (const value of [...catalog, ...selected]) {
      const key = axisKey(value);
      if (!axes.has(key)) axes.set(key, {name: idLabel(value.axis), members: new Set()});
      axes.get(key)!.members.add(value.member);
    }
    return axes;
  });
  let expected: EditGuard;
  function change(key: string, member: string | null) {
    const dimensions = selected.filter(value => axisKey(value) !== key);
    if (member !== null) {
      const choice = catalog.find(value => axisKey(value) === key && value.member === member);
      if (!choice) return;
      dimensions.push(choice);
    }
    onChange(resourceOf({...row, dimensions}), expected);
  }
</script>

<LocationPicker {project} value={row.location} {label}
  onChange={(location: Location | undefined, guard: EditGuard) => onChange(resourceOf({...row, location}), guard)} />
{#if selected.length || catalog.length}
  <SecondaryMenu title="资源维度">
    {#snippet trigger(toggle, open)}
      <button class="btn dimensions" aria-label="资源维度" title={dimensionLabel(selected) || "设置资源维度"}
        aria-haspopup="dialog" aria-expanded={open}
        onclick={() => { if (!open) expected = runtime.captureEdit(project); toggle(); }}>
        {selected.length ? selected.map(v => v.member).join(" · ") : "维度"}
      </button>
    {/snippet}
    {#snippet children(close)}
      {#each axes as [key, axis] (key)}
        <label>{axis.name}
          <select bind:value={() => selected.find(value => axisKey(value) === key)?.member ?? null,
            member => {change(key, member); close();}}>
            <option value={null}>无此维度</option>
            {#each axis.members as member (member)}
              <option value={member}>{member}</option>
            {/each}
          </select>
        </label>
      {/each}
    {/snippet}
  </SecondaryMenu>
{/if}

<style>
  .dimensions { max-width: 8em; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding: 3px 5px; }
  label { display: grid; gap: 4px; margin-block: 6px; font-size: 12px; overflow-wrap: anywhere; }
  select { max-width: 100%; min-width: 0; }
</style>
