<script lang="ts">
  import "$lib/app.css";
  import { onMount, type Snippet } from "svelte";
  import { discoverDesktop } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { DocumentTabs } from "$lib/documents/tabs.svelte";
  import DocumentWindow from "$lib/documents/DocumentWindow.svelte";

  let { children }: { children: Snippet } = $props();

  onMount(() => {
    runtime.initTheme();
    runtime.initFonts();
  });
</script>

{#snippet workspaceNotice(tabs: DocumentTabs)}
  {@const paths = runtime.requestedFiles}
  {#if paths.length}
    <div class="inbox">
      <span role="status" title={paths.join("\n")}>
        收到 {paths.length} 个文件，尚未导入。{paths[0]}{paths.length > 1 ? " 等" : ""}
      </span>
      <button class="btn" onclick={() => {
        tabs.current = null;
        void runtime.answerFileRequests(() => tabs.acceptsWorkspaceFiles);
      }}>在项目工作区打开</button>
      <button class="btn" onclick={() => runtime.answerFileRequests()}>忽略打开请求</button>
    </div>
  {/if}
{/snippet}

<DocumentWindow workspace={discoverDesktop} {children} {workspaceNotice} />

<style>
  .inbox { display: flex; gap: 8px; align-items: center; padding: 6px 10px;
    flex-wrap: wrap; background: var(--panel); border-bottom: 1px solid var(--line); }
  .inbox span { flex: 1 1 14rem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
