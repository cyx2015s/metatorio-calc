<script lang="ts">
  import { SETTINGS_CATALOG, type SettingKey } from "$lib/runtime/bindings";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import { diagnosticFrom } from "$lib/diagnostic";

  let { compact = false }: { compact?: boolean } = $props();
  const fields = SETTINGS_CATALOG.map(entry => entry.field);
  const scope = $derived(runtime.selectedScope);
  const local = $derived(runtime.settingsOwner.target != null);
  const overrides = $derived(new Set(scope?.overrides?.map(o => o.field)));
  const name = $derived((runtime.selectedUniverseId != null ? "宇宙工厂" : "工厂") + " · " + scope?.name);
  let checked = $state<SettingKey[]>([]);
  let base: { guard: EditGuard; owner: typeof runtime.settingsOwner } | undefined;
  let pending = $state(false);
  let error = $state("");
  const inherited = $derived(checked.filter(field => !overrides.has(field)));
  const copied = $derived(checked.filter(field => overrides.has(field)));

  function choose(keys: SettingKey[]) {
    if (!checked.length && keys.length && runtime.selectedProjectId != null) {
      base = { guard: runtime.captureEdit(runtime.selectedProjectId), owner: runtime.settingsOwner };
    }
    if (!keys.length) base = undefined;
    checked = keys;
    error = "";
  }

  async function apply(inherit: boolean) {
    if (!base || pending) return;
    pending = true;
    try {
      await runtime.changeInheritance(inherit ? copied : inherited, inherit, base.guard, base.owner);
      choose([]);
    } catch (e) {
      choose([]);
      error = diagnosticFrom(e).message;
    } finally {
      pending = false;
    }
  }
</script>

{#if scope}
  <div class="scope" class:compact>
    <div class="switch" role="group" aria-label="设置编辑范围">
      <button aria-pressed={!local} onclick={() => runtime.editSettingsLocally(false)}>项目默认</button>
      <button aria-pressed={local} onclick={() => runtime.editSettingsLocally(true)}>当前工厂</button>
    </div>
    <strong title={name}>{name}</strong>
    {#if !compact}
      {#if local}
        <p>未覆盖的设置跟随项目。编辑列表或估算时，本厂会复制整项设置。</p>
        <details>
          <summary>管理继承 · 内置设置已覆盖 {overrides.size} / {fields.length} 项</summary>
          <fieldset disabled={pending}>
            <legend>选择要复制或恢复的设置</legend>
            <label><input type="checkbox" checked={checked.length === fields.length}
              onchange={e => choose(e.currentTarget.checked ? [...fields] : [])} />全选</label>
            {#each SETTINGS_CATALOG as { field: key, label, group, impact }, i (key)}
              {#if !i || SETTINGS_CATALOG[i - 1].group !== group}<strong>{group}</strong>{/if}
              <label title={impact}>
                <input type="checkbox" checked={checked.includes(key)} aria-label={`选择${label}`}
                  onchange={e => choose(e.currentTarget.checked ? [...checked, key] : checked.filter(f => f !== key))} />
                {label}
                <span class:override={overrides.has(key)}>{overrides.has(key) ? "本地" : "继承"}</span>
              </label>
            {/each}
            <div class="actions">
              <button class="btn" disabled={!inherited.length} onclick={() => apply(false)}
                title="将勾选的继承项复制到本厂，保留已有覆盖">复制当前值 ({inherited.length})</button>
              <button class="btn" disabled={!copied.length} onclick={() => apply(true)}
                title="移除勾选的本地值，恢复跟随项目">恢复继承 ({copied.length})</button>
            </div>
          </fieldset>
          {#if error}<p role="alert">{error}</p>{/if}
        </details>
      {:else}
        <p>更改默认值会影响所有继承该项的工厂。当前工厂已覆盖 {overrides.size} 项内置设置。</p>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .scope { display: grid; gap: 7px; min-width: 0; }
  .switch, .actions { display: flex; gap: 4px; flex-wrap: wrap; }
  .switch { background: var(--panel); padding: 3px; border: 1px solid var(--line); border-radius: 7px; }
  button { flex: 1; font: inherit; color: inherit; cursor: pointer; }
  .switch button { border-radius: 4px; border: 0; background: transparent; padding: 6px 4px; font-size: 12px; }
  .switch button[aria-pressed=true] { background: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .compact { display: flex; gap: 12px; align-items: center; flex-wrap: wrap; }
  .compact .switch { min-width: 175px; }
  .compact strong { flex: 1; }
  strong { font-size: 12px; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  p, legend { margin: 0; color: var(--muted); font-size: 11.5px; line-height: 1.55; }
  p[role=alert] { color: var(--danger); }
  summary { color: var(--accent); cursor: pointer; font-size: 12px; }
  fieldset { display: grid; border: 0; min-width: 0; padding: 0; margin: 7px 0 0; }
  fieldset strong { margin: 7px 0 2px; color: var(--accent); }
  label { display: flex; align-items: center; gap: 6px; cursor: pointer; min-height: 27px; font-size: 12px; }
  label span { margin-left: auto; font-size: 11px; color: var(--muted); }
  .override { color: var(--accent); font-weight: 600; }
  .actions { position: sticky; bottom: 0; padding: 6px 0; background: var(--panel); }
  .actions .btn { font-size: 11.5px; min-width: fit-content; padding: 6px; }
</style>
