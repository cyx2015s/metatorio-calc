<script lang="ts">
  import type { inspectActivityProject } from "../../runtime/client";

  type Recovery = Awaited<ReturnType<typeof inspectActivityProject>>;
  let { name, recovery, nativeAvailable, disabled, open, download, close }: {
    name: string;
    recovery: Recovery;
    nativeAvailable: boolean;
    disabled: boolean;
    open: (mode: "native" | "catalog") => void;
    download: (text: string, kind: "original" | "catalog") => void;
    close: () => void;
  } = $props();

  const states: Record<Recovery["state"], string> = {
    matching: "原加载器版本匹配",
    missing: "未安装原加载器",
    changed: "原加载器版本已变化",
    unpinned: "无法核对原加载器版本",
  };
  const canOpenNative = $derived(nativeAvailable && recovery.state === "matching");
</script>

<section aria-label="核对产线工程包">
  <h3>{name}</h3>
  <p>已检查工程包，尚未运行原加载器。载入前会再次核对模型版本，近似假设需重新确认。</p>
  <dl>
    <dt>原加载器</dt>
    <dd><code>{recovery.loader}</code> · <strong class:warn={!canOpenNative}>{states[recovery.state]}</strong></dd>
    <dt>加载器版本</dt><dd><code>{recovery.adapter_revision ?? "未记录"}</code></dd>
    <dt>模型版本</dt><dd><code>{recovery.revision}</code></dd>
  </dl>
  {#if canOpenNative}
    <p>选择「载入原文」会运行本机安装的 <code>{recovery.loader}</code>。请先确认这是你要使用的加载器。</p>
  {/if}
  <p>冻结目录保留全部候选、单位和假设，可用内置解析器独立复算，无法编辑原生参数。</p>
  <div class="actions">
    {#if canOpenNative}
      <button class="btn primary" {disabled} onclick={() => open("native")}>载入原文</button>
    {/if}
    <button class="btn" class:primary={!canOpenNative} {disabled} onclick={() => open("catalog")}>载入冻结目录</button>
    <button class="btn" onclick={() => download(recovery.source, "original")}>下载原文</button>
    <button class="btn" onclick={() => download(recovery.catalog, "catalog")}>下载冻结目录</button>
    <button class="btn ghost" onclick={close}>取消打开</button>
  </div>
</section>

<style>
  section { margin: 12px 0; padding: 14px; border: 1px solid var(--line); border-radius: 6px; }
  h3 { margin: 0; font-size: 15px; }
  p, dl { line-height: 1.6; font-size: 12px; color: var(--muted); }
  p { margin: 6px 0; }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 6px 14px;
    background: var(--panel-elev); border-radius: 5px; padding: 10px 12px; }
  dd { margin: 0; color: var(--text); user-select: text; }
  code { font-family: var(--mono); }
  .warn { color: var(--warn); }
  .actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 12px; }
</style>
