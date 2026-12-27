<script lang="ts">
  import { tick, type Snippet } from "svelte";
  import { dismissHover } from "./hover-controller";

  type Action = { label: string; run: () => void; danger?: boolean };
  let { label, actions, trigger, onOpenChange, captureOnOpen = false }: {
    label: string;
    actions: () => Action[];
    /** Bind mutation targets once per opening. View actions stay live by default. */
    captureOnOpen?: boolean;
    trigger?: Snippet<[(event: MouseEvent) => void, boolean]>;
    onOpenChange?: (open: boolean) => void;
  } = $props();

  let session = $state.raw<{ anchor: HTMLButtonElement; items?: Action[] } | null>(null);
  const anchor = $derived(session?.anchor);
  let menu = $state<HTMLDivElement>();
  const open = $derived(session !== null);

  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }

  function close(restoreFocus = false) {
    if (restoreFocus) anchor?.focus({ preventScroll: true });
    session = null;
  }

  function toggle(event: MouseEvent) {
    dismissHover();
    session = open ? null : {
      anchor: event.currentTarget as HTMLButtonElement,
      items: captureOnOpen ? actions() : undefined,
    };
  }

  let origin: DOMRect | undefined;
  function position() {
    if (!anchor || !menu) return;
    const rect = anchor.getBoundingClientRect();
    origin = rect;
    const pad = 8;
    const left = Math.min(rect.right - menu.offsetWidth, innerWidth - menu.offsetWidth - pad);
    const top = rect.bottom + 4 + menu.offsetHeight <= innerHeight - pad
      ? rect.bottom + 4 : rect.top - menu.offsetHeight - 4;
    menu.style.left = Math.max(pad, left) + "px";
    menu.style.top = Math.max(pad, top) + "px";
  }

  function handleKey(event: KeyboardEvent) {
    if (!menu) return;
    if (event.key === "Tab") {
      close(true);
      return;
    }
    const buttons = Array.from(menu.querySelectorAll("button"));
    const current = buttons.findIndex(button => button === document.activeElement);
    switch (event.key) {
      case "Escape": close(true); break;
      case "ArrowDown": buttons[(current + 1) % buttons.length]?.focus(); break;
      case "ArrowUp": buttons.at(current - 1)?.focus(); break;
      case "Home": buttons[0]?.focus(); break;
      case "End": buttons.at(-1)?.focus(); break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
  }

  $effect(() => { onOpenChange?.(open); });

  $effect(() => {
    if (!open) return;
    void tick().then(() => {
      position();
      menu?.querySelector("button")?.focus({ preventScroll: true });
    });
    function outside(event: Event) {
      const target = event.target as Node;
      if (!menu?.contains(target) && !anchor?.contains(target)) close();
    }
    function onScroll() {
      // 按钮自动滚入可视区时也会收到延迟的 scroll；仅在锚点实际移动后关闭。
      const rect = anchor?.getBoundingClientRect();
      if (origin && rect && (rect.left !== origin.left || rect.top !== origin.top)) close();
    }
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("keydown", handleKey, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", position);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("keydown", handleKey, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", position);
    };
  });
</script>

{#if trigger}
  {@render trigger(toggle, open)}
{:else}
  <button type="button" class="quick-trigger" title={label} aria-label={label}
    aria-haspopup="menu" aria-expanded={open} onclick={toggle}>⋯</button>
{/if}

{#if open}
  <!-- 菜单挂在 body 上，在捕获阶段阻止上层弹窗将这次按下识别为外部点击。 -->
  <div use:portal bind:this={menu} role="menu" tabindex="-1" aria-label={label} class="quick-menu"
    onpointerdowncapture={(event) => event.stopPropagation()}>
    {#each session?.items ?? actions() as action}
      <button type="button" role="menuitem" tabindex="-1" class:danger={action.danger}
        onclick={() => { close(true); action.run(); }}>{action.label}</button>
    {/each}
  </div>
{/if}

<style>
  .quick-trigger {
    display: grid;
    place-items: center;
    flex: 0 0 28px;
    width: 28px;
    height: 26px;
    padding: 0;
    background: transparent;
    border: 0;
    border-radius: var(--radius-sm);
    color: var(--muted);
    font: 700 18px/1 var(--sans, sans-serif);
    cursor: pointer;
  }
  .quick-trigger:hover, .quick-trigger[aria-expanded="true"] {
    color: var(--accent);
    background: var(--accent-dim);
  }
  .quick-menu {
    position: fixed;
    z-index: 60;
    display: grid;
    min-width: 138px;
    max-height: calc(100dvh - 16px);
    overflow: auto;
    padding: 4px;
    background: var(--panel-elev);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }
  .quick-menu button {
    min-height: 32px;
    padding: 0 12px;
    border: 0;
    border-radius: var(--radius-sm);
    color: var(--text);
    background: transparent;
    font: inherit;
    font-size: 12.5px;
    text-align: left;
    cursor: pointer;
  }
  .quick-menu button.danger { color: var(--danger); }
  .quick-menu button:hover, .quick-menu button:focus-visible {
    background: var(--accent-dim);
    outline: none;
  }
</style>
