<script lang="ts">
  import { onMount, type Snippet } from "svelte";
  import { documents, loadGames, nativeGames } from "$lib/runtime/documents.svelte";
  import GameTools from "$lib/ui/analysis/GameTools.svelte";

  let { children, workspace }: { children?: Snippet; workspace?: () => Promise<boolean> } = $props();
  let mode = $state<"loading" | "workspace" | "independent" | "error">("loading");
  let toolsOpen = $state(false);
  let initial = $state.raw<Awaited<ReturnType<typeof documents.takeInitialGame>>>(null);
  let error = $state("");

  async function start() {
    mode = "loading";
    try {
      // Only mount the project page (including its subscriptions, file
      // requests and shortcuts) when the host actually owns a workspace.
      if (children && workspace && await workspace()) {
        mode = "workspace";
        return;
      }
      await loadGames();
      initial = await documents.takeInitialGame();
      if (initial && !nativeGames().some(g => g.id === initial?.game)) {
        throw new Error(`启动文档指定的加载器 ${initial.game} 不可用`);
      }
      toolsOpen = nativeGames().length > 0;
      mode = "independent";
    } catch (e) {
      error = String(e);
      mode = "error";
    }
  }

  onMount(() => { void start(); });
</script>

{#if mode === "workspace" && children}
  {@render children()}
{:else}
  <main>
    <h1>切向量化</h1>
    {#if mode === "loading"}
      <p role="status">正在连接宿主…</p>
    {:else if mode === "error"}
      <p role="alert">{error}</p>
      <button class="btn" onclick={start}>重试连接</button>
    {:else if nativeGames().length}
      <p>可打开独立文档的游戏</p>
      <ul>
        {#each nativeGames() as game (game.id)}
          <li>{game.label}</li>
        {/each}
      </ul>
      <button class="btn primary" onclick={() => (toolsOpen = true)}>打开游戏工具</button>
    {:else}
      <p role="status">当前没有可打开独立文档的游戏。请检查宿主的游戏配置。</p>
    {/if}
  </main>
  {#if toolsOpen}
    <GameTools {initial} close={() => { toolsOpen = false; initial = null; }} />
  {/if}
{/if}

<style>
  main { max-width: 36rem; margin: 0 auto; padding: 12vh 24px 24px; overflow-wrap: anywhere; }
  p { color: var(--muted); }
  [role="alert"] { color: var(--danger); }
  ul { padding-left: 1.2rem; margin-bottom: 1.5rem; }
</style>
