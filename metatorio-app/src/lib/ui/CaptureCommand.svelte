<script lang="ts">
  import { untrack } from "svelte";
  import type { ContextList } from "$lib/runtime/bindings";

  let { base, compilers }: {
    base: string;
    compilers: NonNullable<ContextList["profile_compilers"]>;
  } = $props();

  // The host registry is immutable for this process. Only user-selected
  // providers go into the command. The bridge checks the exact set again.
  let selected = $state(untrack(() => compilers.map(([id]) => id)));
  let tag = $state("my-save");
  const providers = $derived(compilers.map(([id]) => id).filter(id => selected.includes(id)));
  const valid = $derived(/^[^\s\p{C}]+$/u.test(tag));
  const command = $derived(valid && providers.length
    ? ["/metatorio-capture", base, tag, ...providers].join(" ")
    : "");
  let copied = $state("");
  let failed = $state("");

  async function copy() {
    if (!command) return;
    const text = command;
    failed = copied = "";
    try {
      await navigator.clipboard.writeText(text);
      copied = text;
    } catch {
      failed = text;
    }
  }
</script>

<details>
  <summary>生成游戏采集命令</summary>
  <p>请在存档副本中启用导出桥，勾选该游戏内的全部采集扩展。在目标势力的控制台执行命令。</p>
  {#each compilers as [id, title] (id)}
    <label><input type="checkbox" bind:group={selected} value={id} /> {title} · {id}</label>
  {/each}
  <label>存档标签 <input type="text" aria-label="存档标签" bind:value={tag} /></label>
  {#if !valid}
    <span role="alert">请填写不含空格的标签</span>
  {:else if !providers.length}
    <span role="alert">请至少选一个采集扩展</span>
  {:else}
    <code>{command}</code>
    <button class="btn" onclick={copy}>复制采集命令</button>
    {#if copied === command}<span role="status">已复制</span>{/if}
    {#if failed === command}<span role="alert">无法访问剪贴板，请选中上方命令手动复制。</span>{/if}
  {/if}
</details>

<style>
  details { font-size:12px; overflow-wrap:anywhere; margin-top:4px; line-height:1.5 }
  summary { cursor:pointer; color:var(--text) }
  label { display:flex; gap:6px; align-items:center; margin:5px 0 }
  p { margin:6px 0; color:var(--muted) }
  input[type=text] { min-width:0; flex:1 }
  code { display:block; user-select:all; padding:7px; margin:6px 0; background:var(--panel-elev) }
  span { margin-left:6px }
  [role=alert] { color:var(--warn) }
</style>
