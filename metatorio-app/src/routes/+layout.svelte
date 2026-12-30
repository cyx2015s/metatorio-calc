<script lang="ts">
  import "$lib/app.css";
  import { onMount, type Snippet } from "svelte";
  import { discoverDesktop } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import DocumentWindow from "$lib/documents/DocumentWindow.svelte";

  let { children }: { children: Snippet } = $props();

  onMount(() => {
    runtime.initTheme();
    runtime.initFonts();
  });
</script>

<DocumentWindow workspace={discoverDesktop} {children} />
