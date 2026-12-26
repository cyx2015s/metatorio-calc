<script lang="ts">
  import type { ModuleSearchLimit } from "$lib/runtime/bindings";

  let { limit, openPreferences, temperatureWitnesses, notices }: {
    limit?: ModuleSearchLimit | null;
    openPreferences?: () => void;
    temperatureWitnesses?: number | null;
    notices?: string[];
  } = $props();
</script>

{#if limit}
  <div class="module-search-notice" role="status">
    <span>
      <strong>插件组合未穷举。</strong>
      例如 {limit.machine} / {limit.operation} 有 {limit.slots} 个槽、{limit.compatible_modules} 种兼容插件，
      只生成了 {limit.combinations} 种组合。可能有更优方案，可在规划偏好中减少枚举插件后重试。
    </span>
    {#if openPreferences}
      <button class="btn" onclick={openPreferences}>调整插件</button>
    {/if}
  </div>
{/if}

{#each notices ?? [] as message}
  <div class="module-search-notice planning-notice" role="status">{message}</div>
{/each}

{#if temperatureWitnesses}
  <div class="temperature-notice" role="status">
    本次保留了 {temperatureWitnesses} 条零负荷配置，用于确定流体温度转换的范围。删除后可能无法重现当前方案。
  </div>
{/if}

<style>
  .module-search-notice, .temperature-notice {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: center;
    margin: 4px 12px;
    padding-left: 10px;
    border-left: 3px solid var(--warn);
    color: var(--warn);
    font-size: 13px;
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  .temperature-notice { color: var(--muted); border-color: currentColor; }
  span { flex: 1 1 320px; min-width: 0; }
</style>
