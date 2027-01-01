<script lang="ts">
  import "$lib/app.css";
  import DocumentWindow from "$lib/documents/DocumentWindow.svelte";
  import Editor from "$lib/factorio/Editor.svelte";
  import DesktopUpdate from "$lib/ui/DesktopUpdate.svelte";

  let update = $state<ReturnType<typeof DesktopUpdate>>();
</script>

<svelte:head><title>切向量化</title></svelte:head>

{#snippet factorio()}<Editor />{/snippet}

<DocumentWindow views={[{ game: "factorio", render: factorio }]}>
  {#snippet tools(close)}
    <button disabled={!update || update.checking()} onclick={() => { close(); void update?.check(); }}>
      {update?.checking() ? "正在处理更新…" : "检查更新…"}
    </button>
  {/snippet}
  <DesktopUpdate bind:this={update} />
</DocumentWindow>
