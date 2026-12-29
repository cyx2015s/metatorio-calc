<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { processLabel } from "$lib/mechanics/presentation";
  import type { Mechanic } from "$lib/runtime/types";

  let { choose }: {
    choose: (key: NonNullable<Mechanic["process"]>) => void;
  } = $props();
</script>

<div class="choices">
  {#each runtime.catalogIndex?.processes ?? [] as mode (processLabel(mode.process))}
    <button onclick={() => choose(mode.process)}>
      <span>{processLabel(mode.process)}</span>
      <small>{runtime.localizedName("entity", mode.machine.id)} · {runtime.localizedName("quality", mode.machine.quality)}</small>
    </button>
  {:else}
    <span>当前游戏数据没有可用的脚本设备</span>
  {/each}
</div>

<style>
  .choices {
    display: grid;
    gap: 0.25rem;
    max-height: 18rem;
    overflow: auto;
  }
  button {
    display: grid;
    text-align: left;
    overflow-wrap: anywhere;
  }
  small { opacity: 0.8; }
</style>
