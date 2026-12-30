<script module lang="ts">
  import type { ContextInfo } from "$lib/runtime/types";

  /** 上下文来源摘要：游戏版本 + 启用的 mod 数（完整清单在 tooltip）。 */
  export function contextSummary(context: ContextInfo): string {
    const version = context.game_version ?? "版本未知";
    const mods = context.mods.length ? `${context.mods.length} 个 mod` : "无 mod";
    const profile = context.profile;
    return profile
      ? `${version} · ${mods} · ${profile.force} / ${profile.revision}`
      : `${version} · ${mods}`;
  }
</script>

<script lang="ts">
  import { guardWindow } from "$lib/documents/exit.svelte";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { pickDumpFile, pickGameExecutable, pickModDir } from "$lib/runtime/client";
  import { previewProfile, profileRules } from "$lib/runtime/client";
  import CaptureCommand from "./CaptureCommand.svelte";
  import type { ProfilePreview } from "$lib/runtime/bindings";
  import ProfileEditor from "./ProfileEditor.svelte";
  import type { ProjectDocument } from "$lib/runtime/types";
  import { createBackdropClose } from "$lib/ui/modal-backdrop";
  import { decodeExtension } from "$lib/ui/input";
  import { downloadFile } from "$lib/ui/download";
  import type { ConfirmState } from "$lib/ui/WorkspaceDialogs.svelte";

  let {
    dataOpen = $bindable(false),
    loadGameOpen = $bindable(false),
    fontSettingsOpen = $bindable(false),
    project,
    onRenameContext,
    onRequestConfirm,
  }: {
    dataOpen: boolean;
    loadGameOpen: boolean;
    fontSettingsOpen: boolean;
    project: ProjectDocument | null;
    onRenameContext: (context: ContextInfo) => void;
    onRequestConfirm: (state: ConfirmState) => void;
  } = $props();

  let gameExePath = $state("");
  let gameModDir = $state("");
  let loadGameError = $state<string | null>(null);
  let pickingExe = $state(false);
  let pickingMod = $state(false);
  let importing = $state<"picking" | "dump" | "rules" | "preview" | "export">();
  const importBusy = $derived(!!importing || runtime.contextBusy);
  const rulePickers: Record<string, HTMLInputElement> = Object.create(null);
  const capturePickers: Record<string, HTMLInputElement> = Object.create(null);
  let editor = $state.raw<{ input: string; preview: ProfilePreview }>();
  let profileForm = $state<ReturnType<typeof ProfileEditor>>();
  let generation = 0;
  $effect(() => {
    if (!dataOpen) {
      generation++;
      editor = undefined;
    }
  });
  let importError = $state("");
  let importNotice = $state("");

  function deletionMessage(context: ContextInfo) {
    const profile = context.profile;
    const history = "工程和撤销记录只保存上下文 ID。";
    if (!profile) {
      return `删除原始上下文「${context.name}」的缓存？${history}已有规则副本仍可使用。改选后生成新副本或重新导入规则时，需要同一份原始数据。`;
    }
    const backup = profile.replayable
      ? "本地的采集记录和改选方案也会被删除。建议先下载规则 JSON"
      : "请确认已保存原规则文件";
    return `删除规则副本「${context.name}」？${history}${backup}，并保留原始上下文 ${profile.base_context}。`;
  }

  async function downloadRules(id: string) {
    if (importBusy) return;
    const request = ++generation;
    importing = "export";
    importNotice = importError = "";
    try {
      // The host verifies the saved context. Neither a compiler nor a JSON round trip is required.
      const rules = await profileRules(id);
      if (request === generation && dataOpen) downloadFile(rules, `metatorio-rules-${id}.json`);
    } catch (error) {
      if (request === generation && dataOpen) importError = String(error);
    } finally {
      importing = undefined;
    }
  }

  async function openProfile(base: string, source: HTMLInputElement | string) {
    if (importBusy) return;
    const file = typeof source === "string" ? undefined : source.files?.[0];
    if (typeof source !== "string") {
      source.value = "";
      if (!file) return;
    }
    const request = ++generation;
    importing = "preview";
    importNotice = importError = "";
    try {
      if (file && file.size > 16 * 1024 * 1024) throw new Error("采集文件超过 16 MiB");
      const input = typeof source === "string"
        ? await profileRules(source)
        : decodeExtension(await file!.arrayBuffer());
      const preview = await previewProfile(base, input, []);
      if (request === generation && dataOpen) editor = { input, preview };
    } catch (e) {
      if (request === generation) importError = String(e);
    } finally {
      importing = undefined;
    }
  }

  async function importDump() {
    if (importBusy) return;
    importing = "picking";
    importNotice = importError = "";
    try {
      const path = await pickDumpFile();
      if (!path || !dataOpen) return;
      importing = "dump";
      // Pass the native path through. The host also finds adjacent locales
      // and icons, without sending a large data dump through the webview.
      await runtime.loadContextFromDump(path);
      importNotice = "原型数据已载入。请核对下方的全局激活和项目绑定，选择「应用」可切换。";
    } catch (error) {
      importError = String(error);
    } finally {
      importing = undefined;
    }
  }

  async function addRules(base: string, picker: HTMLInputElement) {
    const file = picker.files?.[0];
    picker.value = "";
    if (!file || importBusy) return;
    importing = "rules";
    importNotice = importError = "";
    try {
      // Keep the original numeric literals and any duplicate keys for Rust.
      await runtime.addProfile(base, decodeExtension(await file.arrayBuffer()));
      importNotice = "规则副本已就绪。选择「应用」才会切换上下文。";
    } catch (error) {
      importError = String(error);
    } finally {
      importing = undefined;
    }
  }

  let prevLoadGameOpen = false;
  $effect(() => {
    if (loadGameOpen && !prevLoadGameOpen) {
      loadGameError = null;
      gameExePath = "";
      gameModDir = "";
    }
    prevLoadGameOpen = loadGameOpen;
  });

  function openLoadGame() {
    loadGameError = null;
    gameExePath = "";
    gameModDir = "";
    loadGameOpen = true;
  }

  async function browseGameExe() {
    pickingExe = true;
    try {
      const picked = await pickGameExecutable();
      if (picked) gameExePath = picked;
    } finally {
      pickingExe = false;
    }
  }

  async function browseGameMod() {
    pickingMod = true;
    try {
      const picked = await pickModDir();
      if (picked) gameModDir = picked;
    } finally {
      pickingMod = false;
    }
  }

  async function submitLoadGame() {
    const exe = gameExePath.trim();
    if (!exe) {
      loadGameError = "请选择游戏可执行文件";
      return;
    }
    loadGameError = null;
    try {
      await runtime.loadContextFromExecutable(exe, gameModDir.trim() || null);
      loadGameOpen = false;
    } catch (error) {
      loadGameError = String(error);
    }
  }

  /** 上下文 tooltip：逐条列出启用的 mod 与版本。 */
  function contextTitle(context: ContextInfo): string {
    const lines = [`游戏版本：${context.game_version ?? "未知"}`];
    lines.push(`ID ${context.id}`);
    if (context.mods.length === 0) {
      lines.push("启用 mod：无（或这份缓存没有记录）");
    } else {
      lines.push(`启用 mod（${context.mods.length}）：`);
      for (const mod of context.mods) {
        lines.push(`  ${mod.name}${mod.version ? ` ${mod.version}` : ""}`);
      }
    }
    return lines.join("\n");
  }

  guardWindow(() => {
    const state = profileForm?.exitState();
    return { unsaved: state === "draft" ? ["游戏数据 · 规则草稿"] : [], writing: state === "publishing" };
  });

  function leaveProfile(destination: "list" | "close") {
    const session = editor;
    const leave = () => {
      if (editor !== session || profileForm?.exitState() === "publishing") return;
      editor = undefined;
      if (destination === "close") dataOpen = false;
    };
    if (profileForm?.exitState() === "draft") {
      onRequestConfirm({
        title: "放弃规则改动？",
        message: "本次改选或数字草稿还没有生成规则副本。放弃后，原始采集和已保存的副本都保持不变。",
        confirmLabel: "放弃改动",
        danger: true,
        action: leave,
      });
    } else {
      leave();
    }
  }

  const dataBackdrop = createBackdropClose(() => leaveProfile("close"));
  const fontSettingsBackdrop = createBackdropClose(() => (fontSettingsOpen = false));
  const loadGameBackdrop = createBackdropClose(() => (loadGameOpen = false));

  function handleWindowKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape" && fontSettingsOpen) {
      fontSettingsOpen = false;
    }
  }
</script>

<svelte:window onkeydown={handleWindowKeydown} />

<!-- ══ 游戏数据（上下文与缓存管理） ══ -->
{#if dataOpen}
  <div
    class="backdrop"
    role="button"
    tabindex="0"
    {...dataBackdrop}
  >
    <div class="modal data-modal" role="dialog" aria-modal="true" aria-label="游戏数据与上下文">
      <header class="modal-head">
        <div class="modal-heading">
          <span class="eyebrow">游戏数据</span>
          <strong>{editor ? "势力与规则选择" : "上下文与缓存"}</strong>
        </div>
        <button class="icon-btn" title="关闭游戏数据" aria-label="关闭游戏数据"
          disabled={profileForm?.exitState() === "publishing"} onclick={() => leaveProfile("close")}>×</button>
      </header>

      {#if editor}
        {@const session = editor}
        <ProfileEditor bind:this={profileForm} input={session.input} initial={session.preview} close={(published) => {
          if (editor !== session) return;
          if (!published) return leaveProfile("list");
          editor = undefined;
          importNotice = "规则副本已就绪。选择「应用」才会切换上下文。";
        }} />
      {:else}
      <div class="data-actions">
        <button data-guide="load" class="btn primary" disabled={importBusy}
          onclick={() => { dataOpen = false; openLoadGame(); }}>加载游戏数据…</button>
        <button class="btn" disabled={importBusy} aria-describedby="dump-hint"
          onclick={importDump}>导入原型 JSON…</button>
        <span id="dump-hint" class="muted">选择 dump.json 或 data-raw-dump.json。普通数据将全局激活，已绑定项目不受影响。规则副本需手动应用。</span>
        {#if runtime.profileCompilers === null}
          <span role="alert">规则扩展加载失败，请检查 METATORIO_LUA_PROFILES 中的清单并重启。已生成的副本仍可使用。</span>
        {/if}
      </div>

      {#if importing === "picking"}
        <div class="muted" role="status">正在选择原型文件…</div>
      {:else if importing === "dump"}
        <div class="muted" role="status">正在载入原型数据和本地资源…</div>
      {:else if importing === "rules"}
        <div class="muted" role="status">正在校验规则和生成独立副本…</div>
      {:else if importing === "export"}
        <div class="muted" role="status">正在读取已保存的规则…</div>
      {:else if importing === "preview"}
        <div class="muted" role="status">正在读取势力与可选规则…</div>
      {:else if importError}
        <div class="warn-strip" role="alert">{importError}</div>
      {:else if importNotice}
        <div class="muted" role="status">{importNotice}</div>
      {/if}

      {#if runtime.missingProjectContext}
        <div class="warn-strip">当前项目引用的游戏上下文已删除或不存在，请从下方列表选一个并点「应用」重新绑定。</div>
      {/if}

      {#if runtime.contexts.length === 0}
        <div class="empty-state">
          <strong>还没有游戏上下文</strong>
          <span class="muted">加载 Factorio 可执行文件，或导入一份数据缓存后即可选择。</span>
          <button class="btn primary" disabled={importBusy} onclick={() => { dataOpen = false; openLoadGame(); }}>加载游戏数据</button>
        </div>
      {:else}
        <div class="context-list">
          {#each runtime.contexts as context (context.id)}
            <div
              class="ctx-row data-row"
              class:active={runtime.effectiveContextId === context.id}
            >
              <div class="ctx-main">
                <div class="ctx-name">
                  <span class="ctx-name-text">{context.name}</span>
                  {#if project?.context_id === context.id}<span class="chip ok">项目使用中</span>{/if}
                  {#if project && project.context_id == null && runtime.activeContext?.id === context.id}
                    <span class="chip ok">项目跟随全局</span>
                  {/if}
                  {#if runtime.activeContext?.id === context.id}<span class="chip">全局激活</span>{/if}
                  {#if !context.loaded}<span class="chip">未载入</span>{/if}
                </div>
                <div class="ctx-meta" title={contextTitle(context)}>{contextSummary(context)} · {context.id}</div>
                {#if context.profile}
                  {@const profile = context.profile}
                  <details class="profile">
                    <summary>规则副本 · {profile.replacements} 条配方替换 · {profile.machine_effects} 项设备效果</summary>
                    <div>来源 {profile.base_context} · 存档 {profile.save} · 势力 {profile.force}</div>
                    {#if profile.replayable}
                      <div>{profile.revision}</div>
                      <div>启用 {profile.enabled_recipes} · 禁用 {profile.disabled_recipes} · 替换设备 {profile.machine_replacements}</div>
                    {/if}
                    {#each profile.notes ?? [] as note}
                      <div>{note}</div>
                    {/each}
                    {#each profile.choices as [source, choice]}
                      <div>{source} → {choice}</div>
                    {/each}
                  </details>
                {:else if runtime.profileCompilers?.length && /^[0-9a-f]{16}$/i.test(context.id)}
                  <CaptureCommand base={context.id} compilers={runtime.profileCompilers} />
                {/if}
                {#if context.mods.length > 0}
                  <div class="ctx-mods" title={contextTitle(context)}>
                    {context.mods.slice(0, 5).map((mod) => mod.name).join(" · ")}{context.mods.length > 5 ? ` 等 ${context.mods.length} 个` : ""}
                  </div>
                {/if}
              </div>
              <div class="ctx-actions">
                {#if !context.profile}
                  <input type="file" hidden accept=".json,application/json" bind:this={capturePickers[context.id]}
                    aria-label={`为 ${context.name} 读取势力采集`}
                    onchange={(e) => openProfile(context.id, e.currentTarget)} />
                  <button class="btn" disabled={importBusy}
                    title="用已安装的规则扩展读取游戏采集文件，预览并改选。"
                    onclick={() => capturePickers[context.id].click()}>读取采集…</button>
                  <input type="file" hidden accept=".json,application/json" bind:this={rulePickers[context.id]}
                    aria-label={`为 ${context.name} 导入规则`}
                    onchange={(e) => addRules(context.id, e.currentTarget)} />
                  <button class="btn" disabled={importBusy}
                    title="读取与此上下文匹配的 JSON 规则，生成独立副本。保留原文件和项目绑定。"
                    onclick={() => rulePickers[context.id].click()}>导入规则…</button>
                {:else if context.profile.replayable}
                  {@const base = context.profile.base_context}
                  <button class="btn" disabled={importBusy}
                    title="从同一份原始采集重新编辑，已生成的副本保持不变"
                    onclick={() => openProfile(base, context.id)}>改选…</button>
                  <button class="btn" disabled={importBusy}
                    title={`含规则、原始采集和选择，无需安装扩展即可下载。恢复时在原始上下文 ${base} 上选择「导入规则」。`}
                    onclick={() => downloadRules(context.id)}>下载规则 JSON</button>
                {/if}
                <button
                  class="btn"
                  title={project
                    ? (project?.context_id === context.id
                        ? "当前项目已使用此上下文"
                        : "把当前项目改用此上下文")
                    : (runtime.activeContext?.id === context.id
                        ? "当前为新项目默认上下文"
                        : "设为新项目默认上下文")}
                  disabled={importBusy || (project
                    ? project.context_id === context.id
                    : runtime.activeContext?.id === context.id)}
                  onclick={() => {
                    const currentProject = project;
                    if (currentProject) {
                      runtime.setProjectContext(currentProject.id, context.id).catch(() => {});
                    } else {
                      runtime.setActiveContext(context.id).catch(() => {});
                    }
                  }}
                >应用</button>
                <button class="icon-btn" disabled={importBusy} title="重命名上下文" aria-label="重命名上下文" onclick={() => onRenameContext(context)}>✎</button>
                <button
                  class="icon-btn danger"
                  disabled={importBusy}
                  title={context.profile ? "删除规则副本" : "删除该上下文的缓存"}
                  aria-label={context.profile ? "删除规则副本" : "删除上下文缓存"}
                  onclick={() =>
                    onRequestConfirm({
                      message: deletionMessage(context),
                      confirmLabel: "删除",
                      danger: true,
                      action: () => runtime.deleteContext(context.id).catch(() => {}),
                    })}
                >×</button>
              </div>
            </div>
          {/each}
        </div>
        {#if project}
          {@const projCtx = runtime.effectiveContext}
          {#if projCtx && projCtx.icon_root}
            <div class="kv"><span>图标目录</span><span class="mono small" title={projCtx.icon_root}>{projCtx.icon_root}</span></div>
          {/if}
        {/if}
      {/if}

      <footer class="modal-foot">
        <span class="muted">规则副本保留原始数据。更换上下文后请重新检查设备与求解结果。</span>
        <button class="btn ghost" onclick={() => (dataOpen = false)}>关闭</button>
      </footer>
      {/if}
    </div>
  </div>
{/if}

<!-- ══ 字体设置（纯前端，localStorage） ══ -->
{#if fontSettingsOpen}
  <div
    class="backdrop"
    role="button"
    tabindex="0"
    {...fontSettingsBackdrop}
  >
    <div class="mini-modal font-modal" role="dialog" aria-modal="true" aria-label="字体设置">
      <div class="mini-title">字体设置</div>
      <p class="font-hint">分别指定界面文字与数值/代码使用的字体。设置只保存在本机浏览器中，不写入项目文件。</p>

      <div class="font-section">
        <label for="ui-font">界面字体</label>
        <input
          id="ui-font"
          type="text"
          list="ui-font-presets"
          value={runtime.uiFont}
          placeholder="默认：Inter / 系统 UI"
          spellcheck="false"
          oninput={(event) => runtime.setUiFont(event.currentTarget.value)}
        />
        <datalist id="ui-font-presets">
          <option value="system-ui"></option>
          <option value="Microsoft YaHei"></option>
          <option value="Noto Sans SC"></option>
          <option value="PingFang SC"></option>
          <option value="LXGW WenKai"></option>
          <option value="Sarasa Gothic SC"></option>
          <option value="Inter"></option>
          <option value="IBM Plex Sans"></option>
          <option value="Segoe UI"></option>
        </datalist>
        <div class="font-preview ui">
          <strong>切向量化</strong>
          <span>生产目标 5.0/s · 电磁科技包（粉瓶）· 已启用 · 114.514</span>
        </div>
      </div>

      <div class="font-section">
        <label for="mono-font">代码字体</label>
        <input
          id="mono-font"
          type="text"
          list="mono-font-presets"
          value={runtime.monoFont}
          placeholder="默认：JetBrains Mono / 等宽"
          spellcheck="false"
          oninput={(event) => runtime.setMonoFont(event.currentTarget.value)}
        />
        <datalist id="mono-font-presets">
          <option value="JetBrains Mono"></option>
          <option value="Cascadia Code"></option>
          <option value="Fira Code"></option>
          <option value="Sarasa Term SC Nerd"></option>
          <option value="Consolas"></option>
          <option value="SF Mono"></option>
          <option value="Sarasa Mono SC"></option>
          <option value="ui-monospace"></option>
        </datalist>
        <div class="font-preview mono">
          <span>SC 128.426 · iron-plate 43.8/s · 1,234.56 · 0x1F600</span>
        </div>
      </div>

      <p class="font-hint">输入系统已安装的字体名；留空恢复默认。也可以直接粘贴完整的 font-family 列表（逗号分隔）。</p>
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => runtime.resetFonts()}>恢复默认</button>
        <button class="btn primary" onclick={() => (fontSettingsOpen = false)}>完成</button>
      </div>
    </div>
  </div>
{/if}

{#if loadGameOpen}
  <div class="backdrop" role="button" tabindex="0" {...loadGameBackdrop}>
    <div class="mini-modal load-game">
      <div class="mini-title">加载游戏数据</div>
      <div class="path-field">
        <div class="path-label">游戏可执行文件（必选）</div>
        <div class="path-row" data-guide={!gameExePath.trim() ? "path" : undefined}>
          <input
            bind:value={gameExePath}
            placeholder="游戏可执行文件路径"
            onkeydown={(event) => {
              if (event.key === "Enter" && !event.isComposing) submitLoadGame();
            }}
          />
          <button class="btn" onclick={browseGameExe} disabled={pickingExe}>
            {pickingExe ? "…" : "浏览"}
          </button>
        </div>
      </div>
      <div class="path-field">
        <div class="path-label">Mod 目录（可选，留空 = 原版）</div>
        <div class="path-row">
          <input
            bind:value={gameModDir}
            placeholder="留空使用原版"
            onkeydown={(event) => {
              if (event.key === "Enter" && !event.isComposing) submitLoadGame();
            }}
          />
          <button class="btn" onclick={browseGameMod} disabled={pickingMod}>
            {pickingMod ? "…" : "浏览"}
          </button>
        </div>
      </div>
      {#if loadGameError}
        <div class="err-text">{loadGameError}</div>
      {/if}
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => (loadGameOpen = false)}>取消</button>
        <button class="btn primary" data-guide="submit" onclick={submitLoadGame} disabled={runtime.contextBusy}>
          {runtime.contextBusy ? "加载中…" : "加载"}
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .warn-strip {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    padding: 8px 10px;
    margin: 0 0 10px;
    color: var(--warn);
    background: var(--warn-dim);
    border: 1px solid var(--warn-line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    line-height: 1.45;
    overflow-wrap: anywhere;
    overflow-y: auto;
    max-height: 24vh;
    user-select: text;
  }

  .empty-state {
    display: grid;
    justify-items: center;
    gap: 6px;
    padding: 56px 24px;
    color: var(--muted);
    border: 1px dashed var(--line-strong);
    border-radius: var(--radius);
    text-align: center;
  }

  .empty-state strong {
    color: var(--text);
    font-size: 12.5px;
  }

  .empty-state .muted {
    max-width: 360px;
    font-size: 11.5px;
    line-height: 1.6;
  }

  .backdrop {
    position: fixed;
    z-index: 50;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 24px;
    background: var(--backdrop);
    backdrop-filter: blur(6px);
  }

  .modal {
    width: min(560px, 100%);
    max-height: min(760px, calc(100vh - 48px));
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 18px;
    overflow: hidden;
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }

  .modal.data-modal {
    width: min(780px, 100%);
  }

  .modal-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    padding-bottom: 12px;
    border-bottom: 1px solid var(--line);
  }

  .modal-heading {
    display: grid;
    gap: 3px;
  }

  .modal-heading strong {
    font-size: 14px;
    font-weight: 700;
    letter-spacing: 0.02em;
  }

  .data-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  #dump-hint {
    flex: 1 1 310px;
    font-size: 11px;
    line-height: 1.5;
  }

  .context-list {
    display: grid;
    gap: 6px;
    min-height: 0;
    overflow-y: auto;
    padding-right: 2px;
  }

  .ctx-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }

  .ctx-row:hover {
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .ctx-row.active {
    background: var(--accent-dim);
    border-color: var(--accent-line);
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .ctx-main {
    min-width: 0;
    flex: 1;
    display: grid;
    gap: 3px;
  }

  .ctx-name {
    min-width: 0;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    overflow: hidden;
    font-size: 12px;
    font-weight: 650;
  }

  .ctx-name-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .ctx-meta {
    user-select: text;
    min-width: 0;
    overflow: hidden;
    color: var(--muted);
    font-family: var(--mono);
    font-size: 9.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .profile {
    color: var(--muted);
    font-size: 11px;
    line-height: 1.6;
    overflow-wrap: anywhere;
    user-select: text;
  }

  .profile summary {
    cursor: pointer;
    color: var(--text);
  }

  .ctx-mods {
    min-width: 0;
    overflow: hidden;
    color: var(--faint);
    font-size: 9px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .ctx-actions {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    gap: 3px;
  }

  @media (max-width: 620px) {
    .ctx-row { flex-wrap: wrap; }
    .ctx-main { flex-basis: 100%; }
    .ctx-actions { flex-wrap: wrap; flex-shrink: 1; }
  }

  .modal-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
    font-size: 10px;
  }

  .kv {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 5px 0;
    color: var(--muted);
    font-size: 10.5px;
  }

  .kv .small {
    overflow: hidden;
    max-width: 220px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mini-modal {
    width: min(352px, 100%);
    display: grid;
    gap: 14px;
    padding: 18px;
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }

  .mini-modal.load-game {
    width: min(480px, 100%);
  }

  .font-modal {
    width: min(520px, 100%);
  }

  .font-section {
    display: grid;
    gap: 5px;
  }

  .font-section > label {
    color: var(--faint);
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .font-section input {
    width: 100%;
    font-size: 12px;
  }

  .font-preview {
    min-width: 0;
    display: grid;
    gap: 3px;
    padding: 9px 11px;
    overflow: hidden;
    background: var(--input-bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .font-preview.ui {
    font-family: var(--sans);
  }

  .font-preview.mono {
    font-family: var(--mono);
    font-size: 12px;
  }

  .font-preview strong {
    overflow: hidden;
    font-size: 14px;
    font-weight: 650;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .font-preview span {
    overflow: hidden;
    color: var(--muted);
    font-size: 11px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .font-hint {
    margin: 0;
    color: var(--muted);
    font-size: 10px;
    line-height: 1.55;
  }

  .mini-title {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
    font-size: 13.5px;
    font-weight: 700;
    letter-spacing: 0.02em;
  }

  .mini-modal input {
    min-height: 32px;
    padding: 0 9px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 12px;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }

  .mini-modal input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .mini-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
    padding-top: 12px;
    margin-top: 2px;
    border-top: 1px solid var(--line);
  }

  .path-field {
    display: grid;
    gap: 5px;
  }

  .path-label {
    color: var(--faint);
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.04em;
  }

  .path-row {
    display: flex;
    gap: 6px;
  }

  .path-row input {
    flex: 1;
    min-width: 0;
  }

  .err-text {
    color: var(--danger);
    font-size: 11px;
    line-height: 1.45;
  }
</style>
