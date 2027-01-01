<script lang="ts">
  import { getContext } from "svelte";
  import { IconCache } from "$lib/runtime/icon-cache";
  import type { AssetKey } from "$lib/runtime/game-bindings";

  let { asset }: { asset: AssetKey } = $props();
  const images = getContext<() => {cache: IconCache; scope: string} | null>(IconCache);
  let visible = $state(false);
  function observe(node: HTMLElement) {
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        visible = true;
        observer.disconnect();
      }
    });
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }
  const source = $derived.by(() => {
    const view = images?.();
    return visible && view ? view.cache.get(view.scope, asset) : null;
  });
</script>

<span class="asset" use:observe aria-hidden="true">
  {#await source then url}
    {#if url}<img src={url} alt="" />{/if}
  {/await}
</span>

<style>
  .asset { display: inline-grid; vertical-align: middle; width: 1.6em; height: 1.6em; margin-inline-end: 6px; }
  img { width: 100%; height: 100%; object-fit: contain; }
</style>
