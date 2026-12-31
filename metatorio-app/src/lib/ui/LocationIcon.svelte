<script lang="ts">
  import type { Location } from '$lib/runtime/types';
  import { runtime } from '$lib/runtime/store.svelte';
  import { distinctSite, locationLabel } from '$lib/mechanics/located';
  import Icon from './Icon.svelte';
  let {location, size=24, caption=true}: {location:Location;size?:number;caption?:boolean}=$props();
  const title = $derived(locationLabel(location, (k,n) => runtime.localizedName(k,n)));
</script>
{#if location.kind==='planet'}
  <Icon type="planet" name={location.name} {size} {title} />
{:else if location.kind === "custom"}
  <span {title} aria-label={title}>◇</span>
{:else}
  <Icon type="item" name="space-platform-starter-pack" {size} {title} />
{/if}
{#if caption && distinctSite(location)}
  <span class="site" {title}>{title}</span>
{/if}

<style>
  .site {
    max-width: 11em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: pre;
    font-size: 11px;
    line-height: 1.35;
  }
</style>
