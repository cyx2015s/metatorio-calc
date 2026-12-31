<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte";
  import { inspectionValue } from "$lib/runtime/project-settings";
  import InspectionField from "./InspectionField.svelte";

  const project = $derived(runtime.projectDefaults?.inspection_settings);
  const own = $derived(runtime.settingsOwner.target != null ? runtime.selectedScope?.inspection_settings : project);
  const unavailable = $derived.by(() => {
    const fields = new Set([...Object.keys(project ?? {}), ...Object.keys(own ?? {})]);
    for (const { field } of runtime.inspectionCatalog) fields.delete(field);
    return [...fields];
  });
</script>

{#if runtime.inspectionCatalog.length || unavailable.length}
  <details>
    <summary>分析插件 · {runtime.settingsOwner.target != null ? "当前工厂" : "项目默认"}</summary>
    <p>只影响分析报告的显示，不改变求解和规划。</p>
    {#each runtime.inspectionCatalog as control (control.field)}
      <InspectionField {control} owned={own?.[control.field] !== undefined}
        value={inspectionValue(control, project, own)} />
    {/each}
    {#if unavailable.length}
      <p>以下版本未安装，已保留原设置，暂时无法编辑。</p>
      {#each unavailable as field}<code>{field}</code>{/each}
    {/if}
  </details>
{/if}

<style>
  details { margin-top: 8px; }
  summary { color: var(--accent); font-size: 12px; cursor: pointer; }
  p, code { display: block; margin: 6px 0 0; color: var(--muted); font-size: 11.5px; line-height: 1.55; overflow-wrap: anywhere; }
</style>
