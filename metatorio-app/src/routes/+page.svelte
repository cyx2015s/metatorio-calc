<script lang="ts">
  import "$lib/app.css";
  import DocumentWindow from "$lib/documents/DocumentWindow.svelte";
  import Editor from "$lib/factorio/Editor.svelte";
  import DesktopUpdate from "$lib/ui/DesktopUpdate.svelte";

  const preview = import.meta.env.VITE_METATORIO_PREVIEW === "1";
  let update = $state<ReturnType<typeof DesktopUpdate>>();
</script>

<svelte:head><title>切向量化</title></svelte:head>

{#snippet factorio()}<Editor />{/snippet}

<DocumentWindow views={[{ game: "factorio", render: factorio }]}>
  {#snippet tools(close)}
    {#if preview}
      <span>Metatorio 2.0 预览版</span>
    {:else}
      <button disabled={!update || update.checking()} onclick={() => { close(); void update?.check(); }}>
        {update?.checking() ? "正在处理更新…" : "检查更新…"}
      </button>
    {/if}
  {/snippet}
  {#if !preview}<DesktopUpdate bind:this={update} />{/if}
</DocumentWindow>
