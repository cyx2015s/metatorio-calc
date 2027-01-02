<script lang="ts">
  import { onMount } from "svelte";
  import { relaunch } from "@tauri-apps/plugin-process";
  import { guardWindow, windowExit } from "$lib/documents/exit.svelte";
  import { installedGame } from "$lib/documents/session.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import { commands, type Change, type Kind, type Inventory_Serialize as Inventory,
    type Entry_Serialize as Entry } from "$lib/runtime/plugin-bindings";
  import type { ProjectEditor } from "./editors";

  let {close, editors, openEditor, openData}: {
    close:()=>void;
    editors:ProjectEditor[];
    openEditor:(tool:ProjectEditor)=>void;
    openData:()=>void;
  }=$props();

  const exit = windowExit();
  const kinds = {processes:"生产方式", profile:"规则与采集", inspector:"分析检查"} satisfies Record<Kind,string>;
  const processGroup=$derived(installedGame("factorio")?.capabilities.find(c=>c.id==="processes"));
  let inventory=$state.raw<Inventory>();
  let loading=$state(false);
  let notice=$state("");
  let error=$state("");
  const catalog=$derived(runtime.catalogIndex?.process_menu);
  // Read from the document even when its catalog failed to compile.
  const projects=$derived(runtime.document?.projects??[]);
  const needs=$derived(Object.entries(runtime.projectDefaults?.process_plans?.providers??{}));
  const active=$derived(inventory?.entries.filter(e=>e.active && !e.error).length??0);

  guardWindow(()=>({writing:loading}));
  function show(dialog:HTMLDialogElement) {
    dialog.showModal();
    return {destroy:()=>dialog.close()};
  }
  function exitPanel() { if(!loading)close(); }

  async function perform(run:()=>Promise<Inventory|null>) {
    if(loading)return;
    loading=true;
    notice=error="";
    try {
      const result=await run();
      if(result)inventory=result;
    }catch(e){error=String(e);}
    finally{loading=false;}
  }
  onMount(()=>{void perform(commands.pluginInventory)});

  function add() {
    return perform(async()=>{
      const added=await commands.addPlugin();
      if(added)notice="已添加清单。确认来源可信后，点击「启用」。";
      return added;
    });
  }

  function change(value:Change) {
    return perform(async()=>{
      const result=await commands.changePlugin(value);
      if(value.type==="back-up-and-reset")notice="原文件已在同目录备份为 plugins-*.json.bak，已恢复默认选择。";
      if(value.type==="remove")notice="已从列表移除，磁盘文件保持不变。";
      if(value.type==="revert")notice="已恢复本次启动时的选择。";
      return result;
    });
  }

  function toggle(e:Entry) {
    if(e.origin.type==="builtin")return change({type:"builtin",id:e.id,enabled:!e.enabled});
    if(e.origin.type==="local")return change({type:"local",index:e.origin.index,enabled:!e.enabled});
  }

  function saveCompanion(p:Entry) {
    return perform(async()=>{
      if(await commands.saveCompanion(p.id))notice="伴随 Mod 已导出。请在游戏内启用后采集数据。";
      return null;
    });
  }

  function status(p:Entry) {
    if(p.error)return "清单不可用";
    if(!p.active)return "未启用";
    if(p.origin.type==="builtin" || p.origin.kind==="processes") {
      if(processGroup?.unavailable)return "生产方式加载失败";
      if(processGroup?.contributors && !processGroup.contributors.includes(p.id))return "未被宿主选用";
      if(p.origin.type==="builtin") {
        if(!catalog)return "等待游戏数据";
        if(!catalog.editors.some(e=>e.provider===p.id))return "当前数据未匹配";
        return "已匹配";
      }
    }
    return "已启用";
  }
  async function restart() {
    close();
    await exit.request(relaunch,"重启");
  }
</script>

<dialog use:show aria-label="计算器插件" oncancel={e=>{e.preventDefault();exitPanel();}}>
  <header>
    <div>
      <h2>计算器插件</h2>
      <p>{#if inventory}本次已启用 {active} 项 · {/if}{runtime.effectiveContext?.name || (runtime.hasGameData ? "当前游戏数据" : "尚未加载游戏数据")}</p>
    </div>
    {#if inventory?.supports_lua && !inventory.read_error}
      <button type="button" class="btn primary" disabled={loading} onclick={add}>＋ 添加 Lua 清单…</button>
    {/if}
    <button class="icon-btn" type="button" aria-label="关闭插件管理" disabled={loading} onclick={exitPanel}>×</button>
  </header>
  <div class="list">
    {#if inventory}
      {#if inventory.read_error}
        <div class="hint">
          <strong>插件设置无法读取</strong>
          <p class="error" role="alert">{inventory.read_error}</p>
          <p>本次启动跳过本地插件选择，原文件保留在下面的位置。可修复文件后重启，或备份原文件并恢复默认设置。</p>
          <code>{inventory.file}</code>
          <button type="button" class="btn" disabled={loading} onclick={()=>change({type:"back-up-and-reset"})}>备份并恢复默认设置</button>
        </div>
      {/if}
      {#each needs as [id,version]}
        {@const provider=inventory.entries.find(item=>item.origin.type==="builtin"&&item.id===id)}
        {#if !provider || provider.revision!==version}
          <p class="error hint" role="alert">当前项目需要 {id} 第 {version} 版。请使用包含该版本的计算器打开，工程中的插件数据会保留。</p>
        {/if}
      {/each}
      {#each inventory.entries as entry}
        {@const origin=entry.origin}
        {@const panel=origin.type==="builtin"?editors.find(e=>e.source.provider===entry.id):undefined}
        {@const state=status(entry)}
        {@const using=origin.type==="builtin" ? projects.filter(p=>Object.hasOwn(p.process_plans?.providers??{},entry.id)) : []}
        <article aria-label={entry.title}>
          <div class="badge" class:local={origin.type!=="builtin"}>{origin.type==="builtin"?"内置":"Lua"}</div>
          <div class="info">
            <div class="title">
              <strong>{entry.title}</strong>
              {#if entry.enabled!==entry.active}
                <span class="pending">重启后{entry.enabled?"启用":"停用"}</span>
              {:else}
                <span class="status" class:good={state==="已匹配"||state==="已启用"}>{state}</span>
              {/if}
            </div>
            {#if entry.description}<p>{entry.description}</p>{/if}
            <small>
              {origin.type==="builtin"?"工程编辑与生产方式":kinds[origin.kind]}
              {#if entry.id} · {entry.id}{/if}
              {#if entry.revision} · 版本 {entry.revision}{/if}
            </small>
            {#if origin.type!=="builtin"}
              <code>{origin.path}</code>
              {#if origin.type==="environment"}<small>由 {origin.variable} 指定，请在启动环境中更改。</small>{/if}
            {/if}
            {#if using.length}
              <p class:pending={!entry.enabled}>
                项目「{using.map(p=>p.name).join("」「")}」正在使用。
                {#if !entry.enabled}停用时无法计算这些项目，已保存的插件数据会保留。{/if}
              </p>
            {/if}
            {#if entry.error}<p class="error">{entry.error}</p>{/if}
            <div class="controls">
              {#if panel && runtime.selectedProject}
                <button type="button" class="btn primary" disabled={loading} onclick={()=>openEditor(panel)}>打开{entry.title}</button>
              {:else if origin.type==="builtin" && entry.active}
                <button type="button" class="btn" disabled={loading} onclick={openData}>管理游戏数据</button>
              {/if}
              {#if origin.type==="builtin" && origin.companion}
                <button type="button" class="btn" disabled={loading} onclick={()=>saveCompanion(entry)}>导出伴随 Mod…</button>
              {/if}
            </div>
          </div>
          {#if origin.type!=="environment" && !inventory.read_error}
            <div class="actions">
              <button class="btn" type="button" disabled={loading||!!entry.error&&!entry.enabled}
                onclick={()=>toggle(entry)}>{entry.enabled!==entry.active?"撤回":entry.enabled?"停用":"启用"}</button>
              {#if origin.type==="local"}
                <button class="btn ghost" type="button" disabled={loading} onclick={()=>change({type:"remove",index:origin.index})}>移除</button>
              {/if}
            </div>
          {/if}
        </article>
      {:else}
        <p>当前没有可配置的插件。</p>
      {/each}
      {#if inventory.supports_lua}
        <div class="hint">
          <strong>使用本地 Lua 扩展</strong>
          <p>选择插件的 JSON 清单。将脚本和附带数据保留在原目录，启动时会重新读取。只启用来自可信作者的插件。</p>
          <p>生产方式在加载游戏数据时编译，规则在「游戏数据」中使用，分析检查会在支持的报告里显示。</p>
        </div>
      {/if}
      <details>
        <summary>启动设置和文件位置</summary>
        <code>{inventory.file}</code>
        {#if inventory.provider_selection}<p>外部指定的提供者</p><code>{inventory.provider_selection}</code>{/if}
        <p>设置保存在本机，适用于所有项目。停用插件后，引用它的项目可能无法计算。重新启用后再打开工程即可恢复。</p>
      </details>
    {:else if loading}<p>正在读取插件清单…</p>{/if}
  </div>
  {#if error||inventory?.error}<div class="banner error" role="alert">{error||inventory?.error}</div>
  {:else if notice}<div class="banner" role="status">{notice}</div>{/if}
  <footer>
    {#if inventory?.restart}
      <span class="pending">已保存，重启后生效</span>
      <button class="btn ghost" disabled={loading} onclick={()=>change({type:"revert"})}>撤回更改</button>
      <button class="btn primary" disabled={loading||!!inventory.error} onclick={restart}>重启应用</button>
    {:else}
      <span>插件按启动时的选择加载</span>
      <button class="btn" disabled={loading} onclick={()=>perform(commands.pluginInventory)}>重新检查</button>
      <button class="btn" disabled={loading} onclick={exitPanel}>完成</button>
    {/if}
  </footer>
</dialog>

<style>
  dialog {
    padding:0; border:1px solid var(--line-strong); border-radius:12px;
    width:min(760px,94vw); max-height:88dvh; overflow:hidden;
    color:var(--text); background:var(--panel);
    box-shadow:0 24px 64px #0003; font-size:14px;
  }
  dialog[open] { display:flex; flex-direction:column; }
  dialog::backdrop {background:#0a102248}
  header,footer,.title,.controls {display:flex; align-items:center; gap:8px}
  header,footer {flex:none; padding:16px 22px; border-bottom:1px solid var(--line)}
  header>div, footer>span {flex:1}
  footer {padding-block:12px; color:var(--muted); background:var(--bg); border:0; border-top:1px solid var(--line); font-size:13px}
  h2 {margin:0; font-size:19px}
  p {color:var(--muted); margin:5px 0 0; line-height:1.6; font-size:13px}
  .list {overflow:auto; overscroll-behavior:contain; padding:0 22px 20px}
  article {display:flex; align-items:flex-start; gap:14px; padding:20px 0; border-bottom:1px solid var(--line)}
  .badge {flex:none; display:grid; place-items:center; width:42px; height:42px; border-radius:10px;
    font-weight:650; color:var(--accent);background:var(--accent-dim)}
  .badge.local {color:var(--muted); background:var(--bg); border:1px solid var(--line)}
  .info {min-width:0;flex:1;overflow-wrap:anywhere}
  .title {flex-wrap:wrap;justify-content:flex-start}
  .title strong {font-size:16px}
  .actions {display:grid;gap:5px}
  .controls {flex-wrap:wrap}
  .controls:not(:empty) {margin-top:12px}
  .status, .pending, small {font-size:12px}
  .status {padding:3px 7px; border-radius:4px; background:var(--bg); color:var(--muted)}
  .good {color:var(--ok); background:var(--ok-dim)}
  .pending {color:var(--warn)}
  .hint {padding:16px 0}
  small,code {display:block; color:var(--muted); margin-top:6px}
  code {overflow-wrap:anywhere; white-space:normal; user-select:text; font-size:12px}
  details {font-size:13px; color:var(--muted)}
  summary {cursor:pointer; width:fit-content}
  .banner {font-size:13px; padding:11px 22px; color:var(--accent); background:var(--accent-dim);
    overflow:auto; max-height:128px; overflow-wrap:anywhere;user-select:text}
  .error {color:var(--danger); background:var(--danger-dim)}
  @media(max-width:600px){
    .badge {display:none}
    header,footer {flex-wrap:wrap; padding:12px}
    .list {padding-inline:12px}
    .title {align-items:flex-start;flex-direction:column}
  }
</style>
