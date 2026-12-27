<script lang="ts">
  import { runtime, type EditGuard } from '$lib/runtime/store.svelte';
  import type { Location, ProjectId } from '$lib/runtime/types';
  import { locationKey, locationLabel } from '$lib/mechanics/located';
  import LocationIcon from './LocationIcon.svelte';
  import SecondaryMenu from './SecondaryMenu.svelte';
  type Destination =
    | { forNew: true; project?: never; value?: never; onChange?: never }
    | { forNew?: false; project: ProjectId; value: Location; onChange: (value: Location, expected: EditGuard) => void };
  let picker: Destination & { planetsOnly?: boolean; label?: string } = $props();
  const label = $derived(picker.label ?? '地点');
  const value = $derived(picker.forNew ? runtime.universeAddLocation : picker.value);

  // Only the default for new rows is local. Bind a persisted edit to the
  // publication shown when the user opened this menu, including across undo.
  let choose: (location: Location) => void;
  function beginChoice() {
    if (picker.forNew) return (location: Location) => { runtime.universeAddLocation = location; };
    const expected = runtime.captureEdit(picker.project);
    const apply = picker.onChange;
    return (location: Location) => apply(location, expected);
  }

  const choices=$derived.by(()=>{
    const planets:Location[]=(runtime.catalogIndex?.entries.filter(e=>e.kind==='planet')??[]).map(e=>({kind:'planet',name:e.name}));
    if(value.kind==='planet'&&!planets.some(p=>locationKey(p)===locationKey(value)))planets.unshift(value);
    return picker.planetsOnly?planets:[...planets,{kind:'space'} as Location];
  });
  const name=(location:Location)=>locationLabel(location,(k,n)=>runtime.localizedName(k,n));
</script>
<SecondaryMenu title={label}>
  {#snippet trigger(toggle,open)}
    <button class="location-picker" aria-label={label} title={`${label}：${name(value)}`} aria-haspopup="dialog" aria-expanded={open}
      onclick={() => {
        if (!open) choose = beginChoice();
        toggle();
      }}><LocationIcon location={value} /></button>
  {/snippet}
  {#snippet children(close)}
    <div class="location-grid">
      {#each choices as location (locationKey(location))}
        <button class="location-choice" class:selected={locationKey(location)===locationKey(value)} aria-label={name(location)} aria-pressed={locationKey(location)===locationKey(value)} title={name(location)} onclick={()=>{choose(location);close();}}><LocationIcon {location} size={36} /></button>
      {/each}
    </div>
  {/snippet}
</SecondaryMenu>
<style>
  .location-picker,
  .location-choice {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: 0 0 auto;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    background: var(--panel-elev);
    color: var(--text);
    cursor: pointer;
    transition:
      background var(--transition-fast),
      border-color var(--transition-fast),
      box-shadow var(--transition-fast);
  }
  .location-picker {
    min-width: 26px;
    min-height: 26px;
    padding: 2px;
  }
  .location-grid {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .location-choice {
    min-width: 44px;
    min-height: 44px;
    padding: 6px;
  }
  .location-picker:hover,
  .location-choice:hover {
    background: var(--card-hover);
    border-color: var(--line-strong);
  }
  .location-picker:focus-visible,
  .location-choice:focus-visible {
    outline: 1.5px solid var(--focus);
    outline-offset: 1px;
  }
  .selected,
  .selected:hover {
    border-color: var(--accent);
    background: var(--accent-dim);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
</style>
