<script lang="ts">
  import { onMount } from "svelte";
  import { getVersion } from "@tauri-apps/api/app";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import {
    THEME_KEY, UI_FONT_KEY, MONO_FONT_KEY, applyThemeToDocument,
    applyFontsToDocument, persistFontPreference, type ThemeMode,
  } from "$lib/runtime/theme-fonts";
  import { documentTabs, type Menu } from "./tabs.svelte";

  let { tools, editor }: { tools?: Menu; editor?: Menu } = $props();
  const tabs = documentTabs();
  let trigger: HTMLButtonElement;
  let fonts: HTMLDialogElement;
  let appVersion = $state("");
  let theme = $state<ThemeMode>("system");
  let uiFont = $state("");
  let monoFont = $state("");
  const themes = { system: "系统", light: "亮色", dark: "深色" } as const;
  const modes = Object.keys(themes) as ThemeMode[];

  function close() {
    tabs.menuOpen = false;
    trigger.focus();
  }

  function keydown(e: KeyboardEvent) {
    if (tabs.menuOpen && e.key === "Escape") {
      e.preventDefault();
      close();
    }
  }

  function stored(key: string) {
    try { return localStorage.getItem(key) ?? ""; } catch { return ""; }
  }

  function changeTheme(mode: ThemeMode) {
    theme = mode;
    applyThemeToDocument(mode);
    try { localStorage.setItem(THEME_KEY, mode); } catch { /* current window only */ }
  }

  function setUiFont(value: string) {
    uiFont = persistFontPreference(UI_FONT_KEY, value);
    applyFontsToDocument(uiFont, monoFont);
  }

  function setMonoFont(value: string) {
    monoFont = persistFontPreference(MONO_FONT_KEY, value);
    applyFontsToDocument(uiFont, monoFont);
  }

  function resetFonts() {
    setUiFont("");
    setMonoFont("");
  }

  const zoomKey = "metatorio.uiZoom";
  const zoomLevels = [75, 80, 90, 100, 110, 125, 140, 150];
  let zoom = $state(100);
  let zoomBusy = $state(false);

  async function setZoom(percent: number) {
    if (zoomBusy || !zoomLevels.includes(percent) || percent === zoom) return;
    zoomBusy = true;
    try {
      await getCurrentWebview().setZoom(percent / 100);
      zoom = percent;
      try { localStorage.setItem(zoomKey, String(percent)); } catch { /* 仅本次有效 */ }
    } catch {
      tabs.exit.error = "无法调整界面缩放，请检查 WebView 是否支持缩放。";
    } finally {
      zoomBusy = false;
    }
  }

  onMount(() => {
    const choice = stored(THEME_KEY);
    if (choice === "light" || choice === "dark") theme = choice;
    const media = window.matchMedia("(prefers-color-scheme: light)");
    const sync = () => applyThemeToDocument(theme);
    media.addEventListener("change", sync);
    sync();
    uiFont = stored(UI_FONT_KEY);
    monoFont = stored(MONO_FONT_KEY);
    applyFontsToDocument(uiFont, monoFont);
    void setZoom(Number(stored(zoomKey)));
    getVersion().then(v => (appVersion = v)).catch(() => {});
    return () => media.removeEventListener("change", sync);
  });
</script>

<svelte:window onkeydown={keydown} />

<div class="anchor">
  <button class="icon-btn" bind:this={trigger} aria-label="应用菜单" title="应用菜单"
    aria-expanded={tabs.menuOpen} onclick={() => (tabs.menuOpen = !tabs.menuOpen)}>⋯</button>
  {#if tabs.menuOpen}
    <button class="catcher" aria-label="关闭应用菜单" tabindex="-1" onclick={close}></button>
    <div class="app-menu">
      <div class="menu-label">外观</div>
      <div class="theme-switch" role="group" aria-label="主题">
        {#each modes as mode}
          <button class:active={theme === mode} aria-pressed={theme === mode}
            onclick={() => changeTheme(mode)}>{themes[mode]}</button>
        {/each}
      </div>
      <div class="menu-label">界面缩放</div>
      <div class="theme-switch" role="group" aria-label="界面缩放">
        <button aria-label="缩小界面" disabled={zoomBusy || zoom === zoomLevels[0]}
          onclick={() => setZoom(zoomLevels[zoomLevels.indexOf(zoom) - 1])}>−</button>
        <button title="恢复到 100%" disabled={zoomBusy} onclick={() => setZoom(100)}>{zoom}%</button>
        <button aria-label="放大界面" disabled={zoomBusy || zoom === zoomLevels.at(-1)}
          onclick={() => setZoom(zoomLevels[zoomLevels.indexOf(zoom) + 1])}>＋</button>
      </div>
      <button onclick={() => { close(); fonts.showModal(); }}>字体设置…</button>
      {@render editor?.(close)}
      {@render tools?.(close)}
      <div class="menu-note">切向量化 v{appVersion || "—"} · {theme === "system" ? "跟随系统" : themes[theme]}</div>
    </div>
  {/if}
</div>

<dialog aria-label="字体设置" bind:this={fonts}>
  <div class="mini-title">字体设置</div>
  <p class="font-hint">分别指定界面文字与数值/代码使用的字体。设置只保存在本机浏览器中，不写入项目文件。</p>

  <div class="font-section">
    <label for="ui-font">界面字体</label>
    <input
      id="ui-font"
      type="text"
      list="ui-font-presets"
      value={uiFont}
      placeholder="默认：Inter / 系统 UI"
      spellcheck="false"
      oninput={(event) => setUiFont(event.currentTarget.value)}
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
      <span>生产目标 5.0/s · 已启用 · 示例 12.345</span>
    </div>
  </div>

  <div class="font-section">
    <label for="mono-font">代码字体</label>
    <input
      id="mono-font"
      type="text"
      list="mono-font-presets"
      value={monoFont}
      placeholder="默认：JetBrains Mono / 等宽"
      spellcheck="false"
      oninput={(event) => setMonoFont(event.currentTarget.value)}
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
      <span>SC 128.426 · item 43.8/s · 1,234.56 · 0x1F600</span>
    </div>
  </div>

  <p class="font-hint">输入系统中已安装的字体名，或用逗号分隔多个字体名。留空恢复默认。</p>
  <div class="mini-actions">
    <button class="btn ghost" onclick={() => resetFonts()}>恢复默认</button>
    <button class="btn primary" onclick={() => fonts.close()}>完成</button>
  </div>
</dialog>

<style>
  .anchor { flex: none; position: relative; margin-right: 5px; }
  .catcher { position: fixed; z-index: 110; inset: 0; border: 0; background: transparent; }
  .app-menu { position: absolute; z-index: 111; top: calc(100% + 3px); right: 0;
    width: min(238px, 94vw); max-height: calc(100dvh - 48px); overflow-y: auto;
    background: var(--panel); display: grid; gap: 3px; padding: 7px;
    border: 1px solid var(--line-strong); border-radius: var(--radius); box-shadow: var(--shadow-strong); }
  .menu-label { color: var(--faint); font-weight: 700; font-size: 11px; padding: 6px 8px 2px; }
  .app-menu :global(button) { font: inherit; font-size: 12px; text-align: left; min-height: 30px;
    border: 0; border-radius: var(--radius-sm); padding: 5px 8px; background: transparent;
    color: var(--text); cursor: pointer; }
  .app-menu :global(button:disabled) { opacity: .45; cursor: default; }
  .app-menu :global(button:hover:not(:disabled)) { background: var(--card-hover); }
  dialog[open] { display: grid; gap: 12px; padding: 18px; width: min(520px, 94vw);
    color: var(--text); background: var(--panel); border: 1px solid var(--line-strong);
    border-radius: var(--radius); box-shadow: var(--shadow-strong); }
  dialog::backdrop { background: var(--backdrop); }
  .mini-actions { display: flex; gap: 8px; justify-content: flex-end; }
  .mini-title { font-weight: 700; }
  .menu-note {
    padding: 7px 8px 3px;
    margin-top: 4px;
    color: var(--faint);
    border-top: 1px solid var(--line);
    font-family: var(--mono);
    font-size: 9px;
    line-height: 1.5;
  }

  .theme-switch {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 2px;
    padding: 2px;
    background: var(--input-bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .app-menu .theme-switch button {
    min-height: 26px;
    justify-content: center;
    padding: 0 6px;
    color: var(--muted);
    font-size: 10.5px;
    text-align: center;
    transition: background var(--transition-fast), color var(--transition-fast);
  }

  .app-menu .theme-switch button.active {
    color: var(--accent-ink);
    background: var(--accent);
    box-shadow: none;
    font-weight: 700;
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

  dialog input {
    min-height: 32px;
    padding: 0 9px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 12px;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }

  dialog input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

</style>
