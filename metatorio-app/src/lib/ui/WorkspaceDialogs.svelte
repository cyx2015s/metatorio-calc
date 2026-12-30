<script module lang="ts">
  import type { ScopeAddress } from "$lib/runtime/scope";
  import type { EditGuard } from "$lib/runtime/store.svelte.ts";
  export { backdropKeydown } from "$lib/ui/modal-backdrop";

  export type ConfirmState = {
    title?: string;
    message: string;
    action: () => void;
    confirmLabel?: string;
    cancel?: () => void;
    danger?: boolean;
    expected?: EditGuard;
    trial?: {
      scope: ScopeAddress;
      template: import("$lib/runtime/bindings").NewMechanic_Deserialize;
      location?: import("$lib/runtime/types").Location;
    };
  };

  export type RenameContextState = {
    id: string;
    name: string;
  };

  export type FactoryTab = { scope: ScopeAddress; name: string };
  export type FactoryTarget = FactoryTab & { expected: EditGuard };
  export type NewFactoryState = { kind: "factory" | "universe"; expected: EditGuard };
  export type RenameTargetState =
    | { kind: "project"; name: string; expected: EditGuard }
    | ({ kind: "factory" } & FactoryTarget);

  export type CloseProjectState = {
    expected: EditGuard;
    name: string;
  };
</script>

<script lang="ts">
  import TemplatePreview from "./TemplatePreview.svelte";
  import { tick } from "svelte";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { createBackdropClose, focusDialog } from "$lib/ui/modal-backdrop";

  let {
    newProjectOpen = $bindable(false),
    newFactory = $bindable<NewFactoryState | null>(null),
    onNotice,
    confirmState = $bindable<ConfirmState | null>(null),
    renameCtx = $bindable<RenameContextState | null>(null),
    renameTarget = $bindable<RenameTargetState | null>(null),
    closeProjectState = $bindable<CloseProjectState | null>(null),
  }: {
    newProjectOpen: boolean;
    newFactory: NewFactoryState | null;
    onNotice: (message: string, tone: "warn") => void;
    confirmState: ConfirmState | null;
    renameCtx: RenameContextState | null;
    renameTarget: RenameTargetState | null;
    closeProjectState: CloseProjectState | null;
  } = $props();

  let newProjectName = $state("新项目");
  const factoryNames = $state({ factory: "新工厂", universe: "新宇宙工厂" });
  let renameCtxName = $state("");
  let renameTargetName = $state("");

  $effect(() => {
    if (renameCtx) renameCtxName = renameCtx.name;
  });

  $effect(() => {
    if (renameTarget) renameTargetName = renameTarget.name;
  });

  async function createProject() {
    const name = newProjectName.trim();
    if (!name) return;
    newProjectOpen = false;
    try {
      await runtime.newProject(name);
    } catch {
      /* lastError 已展示 */
    }
  }

  // 撤销、打开外部文件都可能改变焦点。代际与版本由提交端继续核对。
  function stillSelected(expected: EditGuard) {
    if (expected.project === runtime.selectedProjectId) return true;
    onNotice("当前项目已切换，操作已取消。请在目标项目中重新操作。", "warn");
    return false;
  }

  function createFactory() {
    if (!newFactory) return;
    const { kind, expected } = newFactory;
    const name = factoryNames[kind].trim();
    if (!name) return;
    newFactory = null;
    if (!stillSelected(expected)) return;
    const created = kind === "universe"
      ? runtime.addUniverse(name, expected)
      : runtime.addFactory(name, expected);
    created.catch(() => {});
  }

  function closeProject(decision: "save" | "discard") {
    if (!closeProjectState) return;
    const { expected } = closeProjectState;
    closeProjectState = null;
    if (stillSelected(expected)) runtime.closeProject(decision, expected).catch(() => {});
  }

  function confirmRename() {
    const name = renameCtxName.trim();
    if (renameCtx && name) {
      runtime.renameContext(renameCtx.id, name).catch(() => {});
    }
    renameCtx = null;
  }

  const newProjectBackdrop = createBackdropClose(() => (newProjectOpen = false));
  const newFactoryBackdrop = createBackdropClose(() => (newFactory = null));
  function cancelConfirm() {
    confirmState?.cancel?.();
    confirmState = null;
  }
  const confirmBackdrop = createBackdropClose(cancelConfirm);
  const renameCtxBackdrop = createBackdropClose(() => (renameCtx = null));
  const renameTargetBackdrop = createBackdropClose(() => (renameTarget = null));
  const closeProjectBackdrop = createBackdropClose(() => (closeProjectState = null));

  function autoSelect(node: HTMLInputElement) {
    void tick()
      .then(() => tick())
      .then(() => {
        if (node.isConnected) {
          node.focus();
          node.select();
        }
      });
  }

  function confirmRenameTarget() {
    const name = renameTargetName.trim();
    if (!renameTarget || !name || !stillSelected(renameTarget.expected)) {
      renameTarget = null;
      return;
    }
    if (renameTarget.kind === "project") {
      runtime.setProjectName(name, renameTarget.expected).catch(() => {});
    } else {
      runtime.setFactoryName(name, renameTarget.scope, renameTarget.expected).catch(() => {});
    }
    renameTarget = null;
  }
</script>

{#if newProjectOpen}
  <div class="backdrop" role="button" tabindex="0" {...newProjectBackdrop}>
    <div class="mini-modal" data-guide="create">
      <div class="mini-title">新建项目</div>
      <input
        use:autoSelect
        bind:value={newProjectName}
        onkeydown={(event) => {
          if (event.key === "Enter" && !event.isComposing) createProject();
        }}
      />
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => (newProjectOpen = false)}>取消</button>
        <button class="btn primary" onclick={createProject}>创建</button>
      </div>
    </div>
  </div>
{/if}

{#if newFactory}
  {@const adding = newFactory}
  <div class="backdrop" role="button" tabindex="0" {...newFactoryBackdrop}>
    <div class="mini-modal">
      <div class="mini-title">{adding.kind === "universe" ? "新建宇宙工厂" : "新建工厂"}</div>
      <input
        use:autoSelect
        bind:value={factoryNames[adding.kind]}
        onkeydown={(event) => {
          if (event.key === "Enter" && !event.isComposing) createFactory();
        }}
      />
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => (newFactory = null)}>取消</button>
        <button class="btn primary" onclick={createFactory}>创建</button>
      </div>
    </div>
  </div>
{/if}

{#if confirmState}
  {@const confirm = confirmState}
  <div class="backdrop" role="button" tabindex="0" {...confirmBackdrop}>
    <div class="mini-modal" class:trial={!!confirm.trial} role="dialog" aria-modal="true"
      aria-label={confirm.title ?? "确认"} aria-describedby="workspace-confirm-text" use:focusDialog>
      <div class="mini-title">{confirm.title ?? "确认"}</div>
      <div id="workspace-confirm-text" class="confirm-text">{confirm.message}</div>
      {#if confirm.trial && confirm.expected}
        {#key confirm}<TemplatePreview {...confirm.trial} expected={confirm.expected} />{/key}
      {/if}
      <div class="mini-actions">
        <button class="btn ghost" onclick={cancelConfirm}>取消</button>
        <button
          class="btn {confirm.danger ? 'danger' : 'primary'}"
          onclick={() => {
            if (!confirm.expected || stillSelected(confirm.expected)) confirm.action();
            confirmState = null;
          }}
        >{confirm.confirmLabel ?? "确定"}</button>
      </div>
    </div>
  </div>
{/if}

{#if renameCtx}
  <div class="backdrop" role="button" tabindex="0" {...renameCtxBackdrop}>
    <div class="mini-modal">
      <div class="mini-title">重命名上下文</div>
      <input
        use:autoSelect
        bind:value={renameCtxName}
        onkeydown={(event) => {
          if (event.key === "Enter" && !event.isComposing) confirmRename();
        }}
      />
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => (renameCtx = null)}>取消</button>
        <button class="btn primary" onclick={confirmRename}>确定</button>
      </div>
    </div>
  </div>
{/if}

{#if renameTarget}
  <div class="backdrop" role="button" tabindex="0" {...renameTargetBackdrop}>
    <div class="mini-modal">
      <div class="mini-title">{renameTarget.kind === "project" ? "重命名项目" : renameTarget.scope.target.universe != null ? "重命名宇宙工厂" : "重命名工厂"}</div>
      <input
        use:autoSelect
        bind:value={renameTargetName}
        onkeydown={(event) => {
          if (event.key === "Enter" && !event.isComposing) confirmRenameTarget();
        }}
      />
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => (renameTarget = null)}>取消</button>
        <button class="btn primary" onclick={confirmRenameTarget}>确定</button>
      </div>
    </div>
  </div>
{/if}

{#if closeProjectState}
  {@const closing = closeProjectState}
  <div class="backdrop" role="button" tabindex="0" {...closeProjectBackdrop}>
    <div class="mini-modal">
      <div class="mini-title">关闭项目「{closing.name}」</div>
      <div class="confirm-text">
        关闭后项目从当前工作区移除（文件不会删除）。未保存的改动将丢失。
      </div>
      <div class="mini-actions">
        <button class="btn ghost" onclick={() => (closeProjectState = null)}>取消</button>
        <button class="btn" onclick={() => closeProject("save")}>保存并关闭</button>
        <button class="btn danger" onclick={() => closeProject("discard")}>不保存关闭</button>
      </div>
    </div>
  </div>
{/if}

<style>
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

  .confirm-text {
    white-space: pre-line;
    overflow-wrap: anywhere;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .mini-modal.trial {
    width: min(440px, 100%);
    max-height: 92vh;
    overflow-y: auto;
    grid-template-columns: minmax(0, 1fr);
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
</style>
