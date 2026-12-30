<script module lang="ts">
  import type { ModuleConfigInput } from "$lib/runtime/bindings";

  // 模块级共享内存剪贴板：在任意机制卡之间一键复制/粘贴插件与插件塔配置。
  let copiedConfig = $state.raw<ModuleConfigInput | null>(null);
</script>

<script lang="ts">
  // 插件配置编辑器（复刻旧 egui ModuleConfigEditor）：
  // - 机器插件槽：已填槽图标（点击更换，右键 / × 移除）+ 空槽（点击添加），
  //   展示当前品质的实际槽数。整组配置由后端统一校验和提交。
  // - 插件塔：插件塔实体（点击选择）、数量、共享比例、塔内插件（图标 + 数量）。
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { onDestroy, untrack } from "svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { beginEdit, continueEdit, editGuard, sameEdit } from "./edit-guard";
  import HoverIcon from "./HoverIcon.svelte";
  import Icon from "./Icon.svelte";
  import { underflowed } from "./input";
  import { fillLastSlot, modulePage, pasteAdjustment } from "./module-config";
  import { moduleSlots, type MechanicActions } from "$lib/mechanics/actions";
  import type { MechanicEntry, ModuleAction, EditorFacts } from "$lib/runtime/types";

  let {
    entry,
    actions,
    onPickModule,
    onPickBeacon,
    onPickBeaconModule,
  }: {
    entry: MechanicEntry;
    actions: MechanicActions;
    onPickModule: (slot: number) => void;
    /** 省略索引时添加，传入索引时保留该组现有插件并替换塔。 */
    onPickBeacon: (beacon?: number) => void;
    onPickBeaconModule: (beacon: number, module: number) => void;
  } = $props();

  const machineId = $derived(entry.mechanic.machine?.id);
  const quality = $derived(entry.mechanic.machine?.quality ?? "normal");
  const detailKind = $derived(entry.mechanic.type);
  const machineKey = $derived(JSON.stringify([runtime.prototypeKey, actions.commands.scope, entry.id, detailKind, machineId, quality]));
  let mounted = true;
  onDestroy(() => { mounted = false; });
  let machineDetail = $state.raw<EditorFacts | null>();
  /** #15：插件塔数量/插件数量校验失败时的可见提示（原先只有 console.warn，用户看不到）。 */
  let beaconWarning = $state<string | null>(null);
  let batchBusy = $state(false);
  let batchNotice = $state<string | null>(null);

  let modules = $derived(entry.mechanic.modules?.modules ?? []);
  let beacons = $derived(entry.mechanic.modules?.beacons ?? []);
  // A saved row may outlive the catalog or exceed the new capacity.
  // Keep every installed module addressable for removal, even offline.
  const capacity = $derived(moduleSlots(machineDetail ?? null, quality));
  let requestedPage = $state(1);
  const slotPage = $derived(modulePage(modules.length, capacity, requestedPage));
  const adjustment = $derived(pasteAdjustment(copiedConfig, capacity, machineDetail?.uses_beacon_effects === false));
  type Review = NonNullable<typeof adjustment> & {
    edit: ReturnType<typeof destination>;
    installed: number;
    groups: number;
  };
  let review = $state.raw<Review | null>(null);

  // 只随设备或原型库变化刷新，普通插件编辑不重置批量操作和输入。
  $effect(() => {
    const target = machineKey;
    const id = machineId, kind = detailKind;
    batchNotice = null;
    beaconWarning = null;
    requestedPage = 1;
    review = null;
    machineDetail = id ? undefined : null;
    if (!id) return;
    let alive = true;
    untrack(() => runtime.getDeviceFacts(kind, id)).then((detail) => {
      if (alive && target === machineKey) machineDetail = detail;
    });
    return () => {
      alive = false;
    };
  });

  // Capture the actual command destination and revision before looking up a prototype.
  function destination(input?: HTMLInputElement) {
    const { scope } = actions.commands;
    const expected = input ? editGuard(input, scope.project) : runtime.captureEdit(scope.project);
    const commands = runtime.mechanicCommands(scope, expected);
    const id = entry.id, key = machineKey;
    const active = () => mounted && key === machineKey && scope.project === runtime.selectedProjectId
      && scope.factory === (scope.kind === "universe" ? runtime.selectedUniverseId : runtime.selectedFactoryId);
    return { expected, active, send: (action: ModuleAction) => commands.moduleMessage(id, action) };
  }

  function copyModuleConfig() {
    if (!modules.length && !beacons.length) return;
    review = null;
    copiedConfig = $state.snapshot({ modules, beacons });
    batchNotice = "已复制整套插件配置";
  }

  function reviewAdjustment() {
    if (batchBusy || !adjustment) return;
    const edit = destination();
    if (!edit.active()) return;
    batchNotice = null;
    review = { ...adjustment, edit, installed: modules.length, groups: beacons.length };
  }

  async function applyBatch(mode: "fill" | "paste" | "clear" | Review) {
    if (batchBusy) return;
    const approved = typeof mode === "object" ? mode : null;
    if (approved && approved !== review) return;
    const edit = approved?.edit ?? destination();
    review = null;
    if (!edit.active()) return;
    batchBusy = true;
    batchNotice = null;
    beaconWarning = null;
    try {
      if (mode === "clear") {
        await edit.send("clear-modules");
        return;
      }
      const source = approved?.config ?? copiedConfig;
      const installed = modules;
      const detail = machineId ? await runtime.getDeviceFacts(detailKind, machineId) : null;
      if (!edit.active()) return;
      if (!detail) {
        batchNotice = "设备或游戏数据不可用，已保留当前插件配置";
        return;
      }
      if (mode === "fill") {
        const fill = fillLastSlot(installed, moduleSlots(detail, quality));
        if (fill) await edit.send({ "set-module-slot": fill });
        return;
      }
      if (!source) return;
      await edit.send({ "replace-config": { config: source } });
      if (edit.active()) batchNotice = approved ? "已按确认的调整粘贴配置" : "已粘贴插件配置";
    } catch (error) {
      if (edit.active()) batchNotice = diagnosticFrom(error).message;
    } finally {
      batchBusy = false;
    }
  }

  function jumpToPage(input: HTMLInputElement) {
    const page = input.valueAsNumber;
    if (Number.isInteger(page) && input.validity.valid) requestedPage = page;
    else input.value = String(slotPage.page);
  }

  function focusNumber(event: FocusEvent) {
    beginEdit(event.currentTarget as HTMLInputElement, actions.commands.scope.project);
  }

  async function changeNumber(input: HTMLInputElement, beacon: number, field: "count" | "share" | number) {
    const edit = destination(input);
    const row = beacons[beacon];
    if (!row || !edit.active()) return;
    const raw = input.value, value = input.valueAsNumber;
    const read = () => typeof field === "number"
      ? beacons[beacon]?.modules[field]?.[1] ?? 0
      : beacons[beacon]?.[field] ?? 1;
    const unchanged = () => edit.active() && sameEdit(input, edit.expected, raw);
    function reject(message: string) {
      if (!unchanged()) return;
      input.value = String(read());
      beaconWarning = message;
    }

    let action: ModuleAction;
    if (field === "count") {
      if (!Number.isSafeInteger(value) || value <= 0) return reject("插件塔座数必须是大于 0 的整数");
      action = { "set-beacon-count": { beacon, count: value } };
    } else if (field === "share") {
      if (!Number.isFinite(value) || value <= 0) return reject("共享比例必须大于 0");
      action = { "set-beacon-share": { beacon, share: value } };
    } else {
      if (!Number.isSafeInteger(value) || value < 0 || underflowed(input)) {
        return reject("插件数量必须是不小于 0 的整数");
      }
      // An imported tower can be overloaded or its prototype unavailable.
      // Match tower_edit: a decrease need not fix the whole row at once.
      if (value > read()) {
        const detail = await runtime.getEditorFacts("beacon", row.beacon.id);
        if (!unchanged()) return;
        const perBeacon = moduleSlots(detail, row.beacon.quality);
        if (perBeacon == null) return reject("插件塔或游戏数据已变更或不可用，请重新确认数量");
        const capacity = perBeacon * row.count;
        const total = row.modules.reduce((sum, [, count], i) => sum + (i === field ? 0 : count), value);
        if (total > capacity) {
          return reject(`插件数量超出槽位上限：${row.count} 座塔 × 每塔 ${perBeacon} 槽 = ${capacity}`);
        }
      }
      action = { "set-beacon-module-count": { beacon, module: field, count: value } };
    }
    beaconWarning = null;
    if (value === read()) return;
    try {
      const result = await edit.send(action);
      if (edit.active()) continueEdit(input, edit.expected, raw, result);
    } catch (error) {
      reject(diagnosticFrom(error).message);
    }
  }
</script>

<div class="module-editor">
  <div class="me-slots-row">
    <span class="me-label">
      插件槽（{modules.length}/{capacity ?? "?"}）
      {#if capacity == null}
        <span class="muted">{machineDetail === undefined ? "正在读取槽位" : "设备数据不可用"}{modules.length ? "，已装插件仅可移除" : ""}</span>
      {:else if machineDetail?.uses_module_effects === false}
        <span class="muted">当前机器不接收插件效果{modules.length ? "，保留的插件不参与生产和备料" : ""}</span>
      {:else if capacity === 0}
        <span class="muted">当前机器无插件槽{modules.length ? "，已装插件仅可移除" : ""}</span>
      {:else if modules.length > capacity}
        <span class="me-overflow">超出容量的 {modules.length - capacity} 个插件仅可移除</span>
      {:else if modules.length === 0}
        <span class="muted">点击空槽添加</span>
      {/if}
    </span>
    <div class="me-slots">
      {#each slotPage.slots as i (i)}
        {#if i < modules.length}
          {@const canReplace = capacity !== null && i < capacity}
          {@const hint = canReplace ? "点击更换 · 右键移除" : "仅可移除（右键或 ×）"}
          <div class="me-slot">
            <button
              class="icon-btn"
              aria-label={`插件槽 ${i + 1} · ${hint}`}
              aria-disabled={!canReplace}
              onclick={() => { if (canReplace) onPickModule(i); }}
              oncontextmenu={(event) => {
                event.preventDefault();
                actions.commands.setModuleSlot(entry.id, i, null).catch(() => {});
              }}
            >
              <HoverIcon type="item" name={modules[i].id} size={24} detailKind="module" quality={modules[i].quality} {hint} />
            </button>
            <button
              class="me-x"
              aria-label={`移除插件槽 ${i + 1}`}
              title="移除插件"
              onclick={() => actions.commands.setModuleSlot(entry.id, i, null).catch(() => {})}
            >×</button>
          </div>
        {:else}
          {@const title = i === modules.length ? `空插件槽 ${i + 1}` : `选择插件填入第 ${modules.length + 1} 至 ${i + 1} 槽`}
          <button class="icon-btn empty" {title} aria-label={`空插件槽 ${i + 1}`} onclick={() => onPickModule(i)}>
            <Icon type="item" name="+" size={22} {title} />
          </button>
        {/if}
      {/each}
    </div>
    {#if slotPage.pages > 1}
      <div class="me-slot-actions">
        <button class="btn ghost me-batch-btn" disabled={slotPage.page === 1} onclick={() => requestedPage = slotPage.page - 1}>上一页</button>
        <label class="me-num">
          第
          <input type="number" aria-label="插件槽页码" min="1" max={slotPage.pages}
            value={slotPage.page} onchange={(e) => jumpToPage(e.currentTarget)} />
          / {slotPage.pages} 页
        </label>
        <button class="btn ghost me-batch-btn" disabled={slotPage.page === slotPage.pages} onclick={() => requestedPage = slotPage.page + 1}>下一页</button>
        <span class="me-hint">第 {slotPage.slots[0] + 1}–{slotPage.slots[slotPage.slots.length - 1] + 1} 槽</span>
      </div>
      {#if capacity != null && modules.length < capacity}
        <span class="me-hint">选择靠后的空槽时，会用所选插件填满它之前的空槽。</span>
      {/if}
    {/if}
    <div class="me-slot-actions">
      {#if capacity !== null && capacity > 0}
        <button
          type="button"
          class="btn me-batch-btn"
          disabled={batchBusy || modules.length === 0 || modules.length >= capacity}
          title="用当前最后一个插件填满所有空槽"
          onclick={() => applyBatch("fill")}
        >填满剩余槽</button>
      {/if}
      {#if slotPage.slots.length > 0 || beacons.length > 0}
        <button
          type="button"
          class="btn ghost me-batch-btn"
          disabled={batchBusy || (modules.length === 0 && beacons.length === 0)}
          title="清空全部机器插件及插件塔"
          onclick={() => applyBatch("clear")}
        >清空</button>
      {/if}
      <button
        type="button"
        class="btn ghost me-batch-btn"
        disabled={batchBusy || (modules.length === 0 && beacons.length === 0)}
        title="复制当前机器插件与插件塔配置"
        onclick={copyModuleConfig}
      >复制配置</button>
      <button
        type="button"
        class="btn ghost me-batch-btn"
        disabled={batchBusy || !copiedConfig}
        title="整套替换机器插件与插件塔。不兼容时保留当前配置"
        onclick={() => applyBatch("paste")}
      >粘贴配置</button>
      {#if adjustment && !review}
        <button class="btn ghost me-batch-btn" disabled={batchBusy} onclick={reviewAdjustment}>调整后粘贴…</button>
      {/if}
    </div>
    {#if review}
      {@const plan = review}
      <div class="me-warn">
        {#if plan.discarded}舍弃末尾 {plan.discarded} 个机器插件。{/if}
        {#if plan.skipped}该机器不接收插件塔效果，跳过全部 {plan.skipped} 组插件塔。{/if}
        将用 {plan.config.modules.length} 个机器插件和 {plan.config.beacons.length} 组插件塔替换当前的 {plan.installed} 个插件和 {plan.groups} 组插件塔。
        <div class="me-slot-actions">
          <button class="btn me-batch-btn" onclick={() => applyBatch(plan)}>确认调整并粘贴</button>
          <button class="btn ghost me-batch-btn" onclick={() => review = null}>取消</button>
        </div>
      </div>
    {/if}
    {#if batchNotice}
      <div class="me-batch-note" role="status">{batchNotice}</div>
    {/if}
  </div>

  {#snippet addTower()}
    <button class="btn" title="选择插件塔添加到这台机器" onclick={() => onPickBeacon()}>+ 添加插件塔</button>
  {/snippet}
  {#if beacons.length > 0}
    <div class="me-beacons">
      <div class="me-beacons-head">
        <span class="me-label">插件塔</span>
        {@render addTower()}
      </div>
      {#if machineDetail?.uses_beacon_effects === false}
        <div class="me-hint">当前机器不接收插件塔效果。保留的塔和塔内插件不参与生产和备料。</div>
      {/if}
      {#if beaconWarning}
        <div class="me-warn">{beaconWarning}</div>
      {/if}
      <div class="me-hint">
        塔内「插件数量」= 全部插件塔加起来的总数（例：10 座塔 × 每塔 2 槽 → 填 20）
      </div>
      {#each beacons as beacon, bi (bi)}
        <div class="me-beacon">
          <div class="me-beacon-head">
            <button
              class="icon-btn"
              class:empty={!beacon.beacon.id}
              aria-label="选择插件塔"
              onclick={() => onPickBeacon(bi)}
            >
              <HoverIcon
                type="entity"
                name={beacon.beacon.id || "beacon"}
                size={24}
                detailKind={beacon.beacon.id ? "beacon" : undefined}
                quality={beacon.beacon.quality}
                hint={beacon.beacon.id ? "点击更换插件塔" : undefined}
              />
            </button>
            <label class="me-num" title="插件塔的座数（不是塔内插件数）：塔内插件上限 = 塔数 × 每塔插件槽数">
              塔数
              <input
                type="number"
                min="1"
                value={String(beacon.count)}
                title="插件塔的座数（不是塔内插件数）"
                onfocus={focusNumber}
                onchange={(event) => changeNumber(event.currentTarget, bi, "count")}
              />
            </label>
            <label class="me-num" title="每座插件塔平均覆盖的机器数；1 表示不共享。只用于分摊耗电和面积，不改变插件效果">
              共享
              <input
                type="number"
                min="0.1"
                step="0.1"
                value={String(beacon.share)}
                onfocus={focusNumber}
                onchange={(event) => changeNumber(event.currentTarget, bi, "share")}
              />
            </label>
            <button
              class="btn ghost danger"
              title="移除插件塔"
              onclick={() => actions.commands.moduleMessage(entry.id, { "remove-beacon": { beacon: bi } }).catch(() => {})}
            >×</button>
          </div>

          <div class="me-beacon-modules">
            {#each beacon.modules as [module, count], mi (mi)}
              <div class="me-beacon-module">
                <button class="icon-btn" aria-label="选择塔内插件" onclick={() => onPickBeaconModule(bi, mi)}>
                  <HoverIcon type="item" name={module.id} size={20} detailKind="module" quality={module.quality} hint="点击更换塔内插件" />
                </button>
                <input
                  type="number"
                  min="0"
                  value={String(count)}
                  title="该插件在全部插件塔中的总数；上限 = 塔数 × 每塔插件槽数"
                  onfocus={focusNumber}
                  onchange={(event) => changeNumber(event.currentTarget, bi, mi)}
                />
                <button
                  class="btn ghost danger"
                  title="移除塔内插件"
                  onclick={() =>
                    actions.commands
                      .moduleMessage(entry.id, { "remove-beacon-module": { beacon: bi, module: mi } })
                      .catch(() => {})}
                >×</button>
              </div>
            {/each}
            <button
              class="btn"
              title="向这座插件塔添加一种插件"
              onclick={() => onPickBeaconModule(bi, beacon.modules.length)}
            >+ 塔内插件</button>
          </div>
        </div>
      {/each}
    </div>
  {:else}
    {@render addTower()}
  {/if}
</div>

<style>
  .module-editor {
    display: grid;
    gap: 7px;
  }

  .me-label {
    color: var(--faint);
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .me-slots {
    display: flex;
    flex-wrap: wrap;
    gap: 7px;
    align-items: center;
  }

  .me-slots-row {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 6px;
  }

  .me-slot-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
  }

  .me-batch-btn {
    min-height: 24px;
    padding: 0 7px;
    font-size: 10.5px;
  }

  .me-batch-note {
    color: var(--muted);
    font-size: 10.5px;
    line-height: 1.4;
  }

  .me-slots-row .me-label {
    flex: 0 0 auto;
  }

  .me-slot {
    position: relative;
    display: inline-flex;
  }

  .me-overflow { color: var(--danger); }
  .me-slot [aria-disabled="true"] { border: 1px dashed var(--line-strong); cursor: default; }

  .me-x {
    position: absolute;
    top: -6px;
    right: -6px;
    width: 18px;
    height: 18px;
    display: grid;
    place-items: center;
    padding: 0;
    color: var(--danger);
    background: var(--danger-dim);
    border: 1px solid var(--danger-line);
    border-radius: 50%;
    font-size: 11px;
    line-height: 1;
    cursor: pointer;
    transition: background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .me-x:hover {
    color: var(--accent-ink);
    background: var(--danger);
    border-color: var(--danger);
  }

  .me-beacons {
    display: grid;
    gap: 7px;
  }

  .me-beacons-head {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .me-beacons-head .me-label {
    flex: 1;
  }

  .me-hint {
    color: var(--faint);
    font-size: 9.5px;
    line-height: 1.5;
  }

  .me-warn {
    padding: 6px 8px;
    color: var(--danger);
    background: var(--danger-dim);
    border: 1px solid var(--danger-line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
    line-height: 1.45;
  }

  .me-beacon {
    display: grid;
    gap: 6px;
    padding: 8px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .me-beacon-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .me-num {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--muted);
    font-size: 10px;
  }

  .me-num input {
    width: 52px;
    min-height: 24px;
    padding: 0 5px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    font-size: 10px;
    text-align: right;
  }

  .me-num input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .me-beacon-modules {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 5px;
    padding-left: 2px;
  }

  .me-beacon-module {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px 2px 2px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .me-beacon-module:hover {
    border-color: var(--line-strong);
  }

  .me-beacon-module input {
    width: 42px;
    min-height: 22px;
    padding: 0 4px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: 3px;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    font-size: 10px;
    text-align: right;
  }

  .me-beacon-module input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

</style>
