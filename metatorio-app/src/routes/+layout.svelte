<script lang="ts">
  // 全局设计系统：随布局第一时间加载，避免首帧变量未定义。
  import "$lib/app.css";
  import { onMount, type Snippet } from "svelte";
  import { workspaceMounted } from "$lib/runtime/client";
  import { discoverGames, nativeGames } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import GameTools from "$lib/ui/analysis/GameTools.svelte";

  let { children }: { children: Snippet } = $props();
  let mode = $state<"loading" | "workspace" | "independent" | "error">("loading");
  let toolsOpen = $state(false);
  let error = $state("");

  async function start() {
    mode = "loading";
    try {
      // Only mount the project page (including its subscriptions, file
      // requests and shortcuts) when the host actually owns a workspace.
      const mounted = await workspaceMounted();
      if (typeof mounted !== "boolean") throw new Error("宿主未返回有效的工作区状态");
      if (mounted) {
        mode = "workspace";
        return;
      }
      await discoverGames();
      toolsOpen = nativeGames().length > 0;
      mode = "independent";
    } catch (e) {
      error = String(e);
      mode = "error";
    }
  }

  onMount(() => {
    runtime.initTheme();
    runtime.initFonts();
    void start();
  });
</script>

{#if mode === "workspace"}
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
    <GameTools close={() => (toolsOpen = false)} />
  {/if}
{/if}

<style>
  main { max-width: 36rem; margin: 0 auto; padding: 12vh 24px 24px; overflow-wrap: anywhere; }
  p { color: var(--muted); }
  [role="alert"] { color: var(--danger); }
  ul { padding-left: 1.2rem; margin-bottom: 1.5rem; }
</style>
