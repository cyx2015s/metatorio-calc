<script lang="ts">
  import { chooseReferenceProvider, factorioService } from "$lib/runtime/games.svelte";

  let { capability, label, disabled = false }: {
    capability: string;
    label: string;
    disabled?: boolean;
  } = $props();
  const { providers, selected, offerChoice } = $derived(factorioService(capability));
</script>

{#if offerChoice}
  <label>
    {label}
    <select
      {disabled}
      aria-label={label}
      value={selected?.id ?? ""}
      title={selected?.description}
      onchange={(event) => chooseReferenceProvider(capability, event.currentTarget.value)}
    >
      {#if !selected}<option value="" disabled>请选择</option>{/if}
      {#each providers as provider (provider.id)}
        <option value={provider.id} title={provider.description}>{provider.label}</option>
      {/each}
    </select>
  </label>
{/if}

<style>
  label {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: 8px;
    flex: none;
    padding: 4px 6px;
    font-size: 12px;
  }
  select {
    min-width: 0;
    padding: 5px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    background: var(--input-bg);
    color: var(--text);
    font: inherit;
  }
</style>
