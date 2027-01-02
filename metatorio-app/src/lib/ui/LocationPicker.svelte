<script lang="ts">
  import { runtime, type EditGuard } from '$lib/runtime/store.svelte';
  import type { Location, ProjectId } from '$lib/runtime/types';
  import { locationKey, locationLabel } from '$lib/mechanics/located';
  import { idLabel } from '$lib/resource-id';
  import { cargoPartner, inEnvironment, type Destination } from '$lib/mechanics/locations';
  import LocationIcon from './LocationIcon.svelte';
  import SecondaryMenu from './SecondaryMenu.svelte';
  type Picker =
    | { forNew: Destination; partner?:never; project?: never; value?: never; onChange?: never }
    | { forNew?: never; partner?:never; project: ProjectId; value?: Location; onChange: (value: Location | undefined, expected: EditGuard) => void }
    | { forNew?: never; partner: Location; project: ProjectId; value: Location; follow?:never; onChange: (value: Location, expected: EditGuard) => void }
    | { forNew?: never; partner: Location; project: ProjectId; value?: Location; follow: true; onChange: (value: Location | undefined, expected: EditGuard) => void };
  let picker: Picker & { candidates?: Location[]; label?: string; showName?: boolean; explicit?: boolean; emptyLabel?: string } = $props();
  const label = $derived(picker.label ?? '地点');
  const value = $derived(picker.forNew ? runtime.locations[picker.forNew] : picker.value);
  const name = (location: Location) => locationLabel(location, (k,n) => runtime.localizedName(k,n));
  const unbound = $derived(picker.emptyLabel ?? ("跟随默认 · " + (runtime.defaultLocation ? name(runtime.defaultLocation) : "本地")));
  const caption = $derived(value ? name(value) : picker.explicit ? "选择地点" : unbound);
  const accepts = (location: Location) => !picker.partner || cargoPartner(location, picker.partner);
  const choices = $derived((picker.candidates ?? runtime.selectableSites).filter(accepts));
  const environments = $derived(choices.filter(p => p.kind !== "custom" && !p.site));
  let environment = $state.raw<Location>();
  let site = $state('');

  // Only the default for new rows is local. Bind a persisted edit to the
  // publication shown when the user opened this menu, including across undo.
  let choose: (location?: Location) => void;
  function beginChoice() {
    const current = value ?? runtime.defaultLocation;
    environment = environments.find(p => current && inEnvironment(current, p)) ?? environments[0];
    site = '';
    if (picker.forNew) {
      const destination = picker.forNew, owner = runtime.locations;
      return (location?: Location) => {
        if (owner !== runtime.locations) return;
        runtime.selectLocation(destination === "inputs" ? { inputs: location } : { entries: location });
      };
    }
    const expected = runtime.captureEdit(picker.project);
    const apply = picker;
    return (location?: Location) => {
      if (apply.partner && !apply.follow) { if (location) apply.onChange(location, expected); }
      else apply.onChange(location, expected);
    };
  }

</script>
<SecondaryMenu title={label}>
  {#snippet trigger(toggle,open)}
    <button type="button" class="location-picker" aria-label={label} title={`${label}：${caption}`} aria-haspopup="dialog" aria-expanded={open}
      onclick={() => {
        if (!open) choose = beginChoice();
        toggle();
      }}>
      {#if value}<LocationIcon location={value} caption={!picker.showName} />{:else}<span aria-hidden="true">⌂</span>{/if}
      {#if picker.showName || (picker.forNew && !value)}<span class="name">{caption}</span>{/if}
    </button>
  {/snippet}
  {#snippet children(close)}
    {#if picker.partner?.kind === 'space' && picker.partner.orbit}
      <p>当前平台位于{runtime.localizedName('planet', picker.partner.orbit)}轨道。要换星球，请先将货运平台改为「太空」或不限轨道的站点。</p>
    {:else if picker.partner?.kind === 'planet'}
      <p>可选地面星球的轨道，或能连接多颗星球的太空站点。</p>
    {/if}
    {#if value && !choices.some(p => locationKey(p) === locationKey(value))}
      <p role="status">「{name(value)}」不在当前可选地点中。可选择下方地点替换。</p>
    {/if}
    {#if !picker.explicit && (!picker.partner || (picker.follow && runtime.defaultLocation && accepts(runtime.defaultLocation)))}
      <button class="location-choice" class:selected={!value} aria-pressed={!value}
        onclick={() => { choose(); close(); }}>{unbound}</button>
    {/if}
    <div class="location-grid">
      {#each choices as location (locationKey(location))}
        {@const selected = locationKey(location) === locationKey(value)}
        {@const place = runtime.place(location)}
        {@const text = name(location)}
        <button type="button" class="location-choice" class:selected aria-label={text} aria-pressed={selected}
          title={place ? idLabel(place.id) : text} onclick={()=>{choose(location);close();}}>
          <LocationIcon {location} size={24} caption={false} />
          <span>{text}
            {#if place}
              <small>{idLabel(place.class)}{#if place.requires} · 需解锁 {name(place.requires)}{/if}</small>
            {/if}
          </span>
        </button>
      {/each}
    </div>
    {#if environments.length}
      <form onsubmit={event => {
        event.preventDefault();
        if (!environment || !site.trim()) return;
        choose({...environment, site});
        close();
      }}>
        <label>站点环境
          <select bind:value={environment}>
            {#each environments as option (locationKey(option))}
              <option value={option}>{name(option)}</option>
            {/each}
          </select>
        </label>
        <label>站点名称<input type="text" bind:value={site} placeholder="例如 北港" /></label>
        <button class="btn" disabled={!site.trim() || !environment}>使用站点</button>
      </form>
      <p>同一环境中，同名站点共享库存。不同站点需要货运连接。{picker.forNew ? '添加条目后，站点会随工程保存。' : ''}</p>
    {/if}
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
    max-width: 100%;
    gap: 3px;
    min-height: 26px;
    padding: 2px;
  }
  .location-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(170px, 100%), 1fr));
    max-height: min(40dvh, 320px);
    overflow-y: auto;
    gap: 6px;
    padding: 2px;
  }
  .location-choice {
    justify-content: flex-start;
    gap: 7px;
    min-width: 0;
    min-height: 38px;
    padding: 6px;
    text-align: left;
    font-size: 12px;
  }
  .location-choice span { overflow-wrap: anywhere; white-space: pre-wrap; }
  .location-choice small { display: block; color: var(--muted); }
  .name { font-size: 12px; overflow-wrap: anywhere; white-space: pre-wrap; text-align: left; }
  form {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 8px;
    border-top: 1px solid var(--line);
    padding-top: 12px;
    margin-top: 10px;
  }
  label { display: grid; gap: 5px; flex: 1 1 120px; min-width: 0; font-size: 12px; }
  input, select { min-width: 0; width: 100%; height: 30px; }
  p { margin: 6px 0; font-size: 12px; color: var(--muted); line-height: 1.55; }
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
