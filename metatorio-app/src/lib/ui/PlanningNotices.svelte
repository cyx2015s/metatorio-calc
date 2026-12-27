<script lang="ts">
  let { conversionWitnesses, notices }: {
    conversionWitnesses?: number | null;
    notices?: string[];
  } = $props();
</script>

{#each notices ?? [] as message}
  <div class="planning-notice" role="status">{message}</div>
{/each}

{#if conversionWitnesses}
  <div class="conversion-notice" role="status">
    本次保留了 {conversionWitnesses} 条零负荷配置，用于维持温度转换或燃料分配。删除后可能无法重现当前方案。
  </div>
{/if}

<style>
  .planning-notice, .conversion-notice {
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
  .conversion-notice { color: var(--muted); border-color: currentColor; }
</style>
