<script lang="ts">
  import { factorioEnabled } from "$lib/runtime/games.svelte";
  let { hasData, hasFactory, paused, showFactory, showPlan, finish, replay, dataDialog, projectDialog }: {
    hasData: boolean;
    hasFactory: boolean;
    paused: boolean;
    showFactory: () => void;
    showPlan: () => void;
    finish: () => void;
    replay: boolean;
    dataDialog: boolean;
    projectDialog: boolean;
  } = $props();

  const steps = $derived([
    ["载入游戏数据", "点击右上角的「数据」，再选择「加载游戏数据」。"],
    ["创建项目", "打开「项目」菜单，选择「新建项目」。每个新项目都会自带一个空工厂。"],
    ["设置生产目标", "点击「添加目标」选择产品，再修改数量。可直接输入 60/min 或 2/s。已有目标可点击图标更换产品。"],
    ["接入电力与热量", "暂时不规划能源生产时，点击「免费电力与热量」，即可无限使用零成本的外部电力和热量。"],
    ["自定义外部输入", "点击「添加外部输入」，选择从厂外供应的物品或流体，例如铁板。添加后可以调整成本。"],
    ["编辑科技里程碑", "点击顶栏的旗帜，选择「项目默认」或「当前工厂」，按科技进度锁定或解锁里程碑。也可以跳过这一步。"],
    factorioEnabled("plan")
      ? ["优先使用自动规划", "设置好目标和输入后，建议先点「自动规划」生成生产方案，再按需调整机器和配方。"]
      : ["添加生产机制", "点击「添加机制」，选择配方、机器或其他生产方式。每次修改后会自动复算。"],
  ]);
  const hints: Record<string, string> = {
    load: "点击「加载游戏数据」，打开游戏路径设置。",
    path: "点击「浏览」选择异星工厂的可执行文件（Windows 下为 factorio.exe），也可以直接粘贴路径。",
    submit: "使用原版时可将 Mod 目录留空。点击「加载」，等待游戏数据载入。",
    create: "为项目取个名字，点击「创建」或按回车确认。",
    more: "打开顶栏的「⋯」，选择「里程碑」。设置前先确认要编辑项目默认值还是当前工厂。",
    inputs: "点击「外部输入」展开面板。",
  };

  let step = $state(0);
  let card = $state<HTMLElement>();
  let anchor = $state("");
  let visible = $state(false);
  let rect = $state({ x: 0, y: 0, width: 0, height: 0 });
  let position = $state({ x: 0, y: 0 });
  let canAdvance = $derived(step === 0 ? hasData : step === 1 ? hasFactory : true);

  // 重播时允许沿用当前数据和工厂，也可以重新加载或新建。
  let waitForData = $state(false);
  let waitForProject = $state(false);
  $effect(() => {
    if (!hasData || dataDialog) waitForData = true;
    if (!hasFactory || projectDialog) waitForProject = true;
    if (step === 0 && hasData && !dataDialog && (!replay || waitForData)) step = 1;
    if (step === 1 && hasFactory && !projectDialog && (!replay || waitForProject)) step = 2;
    if (step >= 2 && !hasFactory) step = 1;
  });

  $effect(() => {
    if (step >= 2 && step <= 4) showFactory();
    if (step === steps.length - 1) showPlan();
  });

  $effect(() => {
    const panel = card;
    visible = false;
    if (!panel || paused || (dataDialog && step !== 0) || (projectDialog && step !== 1)) return;
    const keys = [
      ["path", "submit", "load", "data"],
      ["create", "new", "project"],
      ["targets"], ["energy", "inputs"], ["custom", "inputs"], ["milestones", "more"], [factorioEnabled("plan") ? "plan" : "manual"],
    ][step];
    let current: HTMLElement | null = null;
    let frame = 0;
    let reveal = true;
    const observer = new ResizeObserver(schedule);
    observer.observe(panel);

    function update() {
      frame = 0;
      const target = keys.map(key => document.querySelector<HTMLElement>(`[data-guide="${key}"]`)).find(Boolean);
      if (!target || !panel || document.querySelector(".app-menu") ||
          (document.querySelector(".factory-menu") && !target.closest(".factory-menu"))) {
        visible = false;
        reveal = true;
        return;
      }
      if (target !== current) {
        if (current) observer.unobserve(current);
        current = target;
        observer.observe(target);
        anchor = target.dataset.guide!;
        reveal = true;
      }
      if (reveal) {
        reveal = false;
        target.scrollIntoView({ block: "nearest", inline: "nearest" });
      }
      const r = target.getBoundingClientRect();
      const clip = target.closest(".rail-scroll, .project-menu")?.getBoundingClientRect();
      const workspace = target.closest(".workspace")?.getBoundingClientRect();
      const top = Math.max(r.top, clip?.top ?? 0, workspace?.top ?? 0);
      const bottom = Math.min(r.bottom, clip?.bottom ?? innerHeight, workspace?.bottom ?? innerHeight);
      visible = bottom > top && r.width > 0;
      rect = { x: r.left, y: top, width: r.width, height: bottom - top };
      const w = panel.offsetWidth, h = panel.offsetHeight;
      // 尽量把整张表单留给用户，窗口过小时优先避开当前控件。
      const modal = target.closest(".mini-modal, .data-modal")?.getBoundingClientRect();
      const room = modal && Math.max(modal.left, innerWidth - modal.right) >= w + 26;
      const vertical = modal && Math.max(modal.top, innerHeight - modal.bottom) >= h + 26;
      const box = modal && (room || vertical) ? modal : r;
      const right = box.right + 16, left = box.left - w - 16;
      const beside = right + w <= innerWidth - 10 || left >= 10;
      const x = beside ? (right + w <= innerWidth - 10 ? right : left) : r.left;
      const y = beside ? top : (box.bottom + h + 26 <= innerHeight ? box.bottom + 16 : box.top - h - 16);
      position = {
        x: Math.max(10, Math.min(x, innerWidth - w - 10)),
        y: Math.max(10, Math.min(y, innerHeight - h - 10)),
      };
    }
    function resize() {
      reveal = true;
      schedule();
    }
    function schedule() {
      if (!frame) frame = requestAnimationFrame(update);
    }
    // 菜单和弹窗按需挂载，路径填好后高亮会移到加载按钮。
    const changes = new MutationObserver(schedule);
    changes.observe(document.body, { childList: true, subtree: true, attributeFilter: ["data-guide"] });
    window.addEventListener("scroll", schedule, true);
    window.addEventListener("resize", resize);
    schedule();
    return () => {
      observer.disconnect();
      changes.disconnect();
      window.removeEventListener("scroll", schedule, true);
      window.removeEventListener("resize", resize);
      cancelAnimationFrame(frame);
    };
  });
</script>

{#if visible}
  <div class="spotlight" aria-hidden="true"
    style={`left:${rect.x}px;top:${rect.y}px;width:${rect.width}px;height:${rect.height}px`}></div>
{/if}
<aside bind:this={card} class="guide" aria-label="新手引导" aria-live="polite"
  style:visibility={visible ? "visible" : "hidden"}
  style:left={position.x + "px"} style:top={position.y + "px"}>
  <header>
    <strong>{steps[step][0]}</strong>
    <span>{step + 1} / {steps.length}</span>
  </header>
  <p>{hints[anchor] ?? steps[step][1]}</p>
  <footer>
    <button class="btn ghost" onclick={finish}>跳过引导</button>
    {#if canAdvance && !dataDialog && !projectDialog}
      <button class="btn primary" onclick={() => step === steps.length - 1 ? finish() : step++}>
        {step === steps.length - 1 ? "完成" : "下一步"}
      </button>
    {/if}
  </footer>
</aside>

<style>
  .spotlight, .guide {
    position: fixed;
    z-index: 10000;
    border-radius: 8px;
  }
  .spotlight {
    pointer-events: none;
    outline: 2px solid var(--accent);
    outline-offset: 3px;
    box-shadow: 0 0 0 100vmax rgb(0 0 0 / 36%);
  }
  .guide {
    width: min(300px, calc(100vw - 20px));
    max-height: calc(100vh - 20px);
    overflow: auto;
    padding: 16px;
    color: var(--text);
    background: var(--panel-elev);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow-strong);
  }
  header, footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  strong { font-size: 15px; }
  span { color: var(--muted); font-family: var(--mono); }
  p { color: var(--muted); font-size: 13px; line-height: 1.65; margin: 9px 0 16px; }
  @media (max-height: 570px) {
    .guide { padding: 9px 12px; width: min(420px, calc(100vw - 20px)); }
    header { padding-right: 90px; }
    strong { font-size: 13px; }
    p { font-size: 12px; margin: 7px 0 0; line-height: 1.45; }
    footer { justify-content: flex-end; }
    footer :global(.ghost) { position: absolute; top: 4px; right: 6px; }
  }
</style>
