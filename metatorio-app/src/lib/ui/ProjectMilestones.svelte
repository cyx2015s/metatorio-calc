<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte";
  import { accessibleKind, accessibleName, type Accessible, type CatalogKind, type ProjectDocument } from "$lib/runtime/types";
  import { flowName } from "$lib/display-labels";
  import HoverIcon from "./HoverIcon.svelte";
  import RichText from "./RichText.svelte";
  import SettingsScope from "./SettingsScope.svelte";
  import { settingLabels, toggles, toggleSetting } from "$lib/runtime/project-settings";
  import { commitToggle } from "./edit-guard";
  import { createBackdropClose } from "./modal-backdrop";
  import type { OpenSelectorFn } from "./PlanningPreferencesModal.svelte";

  let { project, onOpenSelector, close }: {
    project: ProjectDocument;
    onOpenSelector: OpenSelectorFn;
    close?: () => void;
  } = $props();
  const milestones = $derived(runtime.orderedMilestones ?? project.settings.milestones);
  const backdrop = createBackdropClose(() => close?.());
  function show(node: HTMLDialogElement) {
    node.showModal();
    return { destroy: () => node.close() };
  }

  // 可选节点与项目可达性对象保持一致。
  const markKinds: { kind: CatalogKind; label: string }[] = [
    { kind: "item", label: "物品" },
    { kind: "recipe", label: "配方" },
    { kind: "entity", label: "实体" },
    { kind: "technology", label: "科技" },
    { kind: "fluid", label: "流体" },
    { kind: "quality", label: "品质" },
    { kind: "planet", label: "星球" },
  ];

  function makeAccessible(kind: CatalogKind, name: string): Accessible {
    switch (kind) {
      case "technology":
        return { Tech: name };
      case "recipe":
        return { Recipe: name };
      case "quality":
        return { Quality: name };
      case "fluid":
        return { Fluid: name };
      case "planet":
        return { Planet: name };
      case "entity":
        return { Entity: name };
      default:
        return { Item: name };
    }
  }

</script>

{#snippet editor()}
    <label class="check" title={toggles.all_accessible.help}>
      <input
        type="checkbox"
        checked={project.settings.all_accessible}
        onchange={e => commitToggle(e.currentTarget, () => project.settings.all_accessible,
          enabled => runtime.setValue(toggleSetting("all_accessible", enabled)))}
      />
      {settingLabels.all_accessible}（全部可用）
    </label>
    {#if project.settings.all_accessible}
      <p class="bypass">当前所有科技都可用。关闭「无视可达性」后，里程碑才会限制规划。</p>
    {/if}
    <div class="field">
      <span class="field-label">取消勾选后，依赖该节点的内容也会锁定。</span>
      <div class="milestones">
        {#each milestones as milestone, i (i)}
          <div class="milestone">
            <HoverIcon
              projectDefaults={runtime.settingsOwner.target == null}
              type={accessibleKind(milestone.node)}
              name={accessibleName(milestone.node)}
              size={22}
              detailKind={accessibleKind(milestone.node)}
            />
            <span class="name">
              <RichText
                text={typeof milestone.node === "string"
                  ? flowName(milestone.node, (kind, name) => runtime.richName(kind, name))
                  : runtime.richName(accessibleKind(milestone.node), accessibleName(milestone.node))}
              />
            </span>
            <label class="check" title={milestone.unlocked ? "点击锁定该里程碑及其依赖" : "点击解锁该里程碑"}>
              <input
                type="checkbox"
                aria-label={runtime.localizedName(accessibleKind(milestone.node), accessibleName(milestone.node))}
                checked={milestone.unlocked}
                onchange={e => commitToggle(e.currentTarget, () => milestone.unlocked,
                  unlocked => runtime.setMilestoneUnlocked(milestone.node, unlocked))}
              />
            </label>
            <button
              class="icon-btn danger"
              title="移除里程碑"
              aria-label="移除里程碑"
              onclick={() => runtime.removeMilestone(milestone.node).catch(() => {})}
            >×</button>
          </div>
        {:else}
          <span class="muted">还没有里程碑</span>
        {/each}
      </div>
    </div>
    <div class="button-row two">
      <button
        class="btn"
        title="选择一个物品、科技或配方作为里程碑"
        onclick={() => {
          const expected = runtime.captureEdit(project.id);
          onOpenSelector({
            kind: "item",
            title: "选择里程碑",
            kinds: markKinds,
            onSelect: () => {},
            onPickKind: (kind, name) => void runtime.addMilestone(makeAccessible(kind, name), true, expected).catch(() => {}),
            respectAccessibility: false,
          });
        }}
      >+ 添加里程碑</button>
      <button
        class="btn"
        title="用当前上下文中的默认里程碑替换列表"
        onclick={() => runtime.setDefaultMilestones().catch(() => {})}
      >设置默认里程碑</button>
    </div>
{/snippet}

{#if close}
  <dialog use:show aria-labelledby="milestone-title" oncancel={close} {...backdrop}>
    <div class="editor">
      <header>
        <div>
          <h2 id="milestone-title">科技里程碑</h2>
          <p>{runtime.settingsOwner.target ? "仅对当前工厂生效。" : `设置对「${project.name}」中继承该项的工厂生效。`}</p>
        </div>
        <button class="icon-btn" aria-label="关闭里程碑" onclick={close}>×</button>
      </header>
      <SettingsScope compact />
      {@render editor()}
      <footer>
        <span>已解锁 {milestones.filter(m => m.unlocked).length} / {milestones.length}</span>
        <button class="btn primary" onclick={close}>完成</button>
      </footer>
    </div>
  </dialog>
{:else}
  <div class="section-head"><span>里程碑</span><span class="count">{milestones.length}</span></div>
  {@render editor()}
{/if}

<style>
  dialog {
    width: min(520px, calc(100vw - 28px));
    max-height: calc(100dvh - 28px);
    margin: auto;
    padding: 0;
    color: var(--text);
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }
  dialog::backdrop { background: var(--backdrop); backdrop-filter: blur(5px); }
  .editor { display: flex; flex-direction: column; gap: 10px; padding: 18px; max-height: calc(100dvh - 32px); overflow: auto; }
  header, footer { display: flex; justify-content: space-between; gap: 12px; align-items: center; }
  header { align-items: flex-start; }
  h2 { font-size: 16px; margin: 0 0 5px; }
  header p, .bypass, footer span { font-size: 12px; line-height: 1.55; color: var(--muted); margin: 0; overflow-wrap: anywhere; }
  header button { flex: none; }
  .bypass { padding: 7px 9px; border-left: 2px solid var(--accent); background: var(--accent-dim); }
  .editor .field { display: flex; flex-direction: column; min-height: 72px; }
  .editor .milestones { overflow-y: auto; min-height: 40px; }
  footer { padding-top: 10px; border-top: 1px solid var(--line); }
  .section-head { margin-top: 0; }
  .field { margin: 8px 0; }
  .button-row { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; margin-top: 8px; }
  .button-row .btn { width: 100%; }
  .milestones { display: grid; gap: 2px; min-width: 0; }
  .milestone {
    min-width: 0; display: flex; align-items: center; gap: 8px; min-height: 34px;
    padding: 3px 6px; border: 1px solid transparent; border-radius: var(--radius-sm);
  }
  .milestone:hover, .milestone:focus-within { background: var(--card-hover); border-color: var(--line); }
  .milestone .check { margin: 0; }
  .milestone button { min-width: 26px; min-height: 26px; }
  .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 12px; }
</style>
