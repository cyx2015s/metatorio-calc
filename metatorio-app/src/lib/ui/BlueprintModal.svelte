<script lang="ts">
  import { tick, untrack } from "svelte";
  import { compactNumber } from "$lib/format";
  import { factorioService } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import type {
    BlueprintExportResult,
    BlueprintGenerateOptions,
    BlueprintLogisticsCatalog,
    TimeScale,
  } from "$lib/runtime/types";
  import BlueprintResult from "./BlueprintResult.svelte";
  import Icon from "./Icon.svelte";
  import { createBackdropClose } from "./modal-backdrop";

  let {
    open = $bindable(false), projectId, factoryId, factoryName = "", timeScale = "seconds",
  }: {
    open: boolean;
    projectId: number | null;
    factoryId: number | null;
    factoryName?: string;
    timeScale?: TimeScale;
  } = $props();

  function defaults() {
    const values = {
      planner: "",
      manual_logistics: false,
      output_side: "any" as NonNullable<BlueprintGenerateOptions["output_side"]>,
      boxed_outputs: [] as NonNullable<BlueprintGenerateOptions["boxed_outputs"]>,
      input_side: "any" as NonNullable<BlueprintGenerateOptions["input_side"]>,
      roboport_name: "",
      belt_name: "auto", underground_name: "auto", splitter_name: "auto", pole_name: "auto",
      inserter_name: "auto", long_inserter_name: "auto", output_inserter_name: "auto",
      inserter_quality: "normal", pole_quality: "normal",
      stack_size: 1,
      fixed_beacons: false,
      placement_trials: undefined as number | undefined,
      layout_seed: undefined as number | undefined,
      max_width: undefined as number | undefined,
      max_height: undefined as number | undefined,
      max_extra_machines: undefined as number | undefined,
      pace_recovery: true, include_port_labels: true, include_sandbox_io: false,
    };
    return values satisfies BlueprintGenerateOptions;
  }

  let draft = $state(defaults());
  let catalog = $state.raw<BlueprintLogisticsCatalog | null>(null);
  let result = $state.raw<BlueprintExportResult | null>(null);
  let controls = $state<HTMLFormElement>();
  let busy = $state<"catalog" | "layout" | null>(null);
  let error = $state("");
  let copied = $state(false);
  let fallback = $state(false);
  let textBox = $state<HTMLTextAreaElement>();
  let applied = $state("");
  // Blueprint generation solves a fresh snapshot. Equivalent costs and machine
  // counts tell us nothing about its inputs. The store retains the same version
  // object across edits to sibling factories and display-only settings.
  const version = $derived(projectId == null || factoryId == null || runtime.selectedUniverseId != null
    ? null : runtime.analysisVersion({ project: projectId, factory: factoryId }));
  const context = $derived(runtime.effectiveContextId);
  const game = $derived.by(() => {
    void runtime.prototypeKey;
    void runtime.publicationVersion;
    return projectId == null ? null : runtime.captureEdit(projectId).context_generation;
  });
  const owner = $derived(version && { projectId, factoryId, version, context, game });
  // A rename changes the label encoded in the blueprint but keeps the draft.
  const source = $derived(owner && { owner, factoryName });
  let loaded: typeof source = null;
  let request = 0;
  function current(id = request) {
    return open && !!loaded && loaded === source && id === request;
  }
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  const signature = $derived(JSON.stringify(draft));
  const dirty = $derived(!!result && applied !== signature);
  const selectedBelt = $derived(catalog?.belts.find(b =>
    b.belt_name === (draft.belt_name === "auto" ? catalog?.default_belt_name : draft.belt_name),
  ) ?? catalog?.belts[0]);
  const armGrade = $derived(catalog?.qualities.find(q => q.name === draft.inserter_quality));
  const poleGrade = $derived(catalog?.qualities.find(q => q.name === draft.pole_quality));
  type Product = NonNullable<BlueprintGenerateOptions["boxed_outputs"]>[number];
  const productKey = (p: Product) => JSON.stringify([p.id, p.quality]);
  const productName = (p: Product) => runtime.localizedName("item", p.id)
    + (p.quality === "normal" ? "" : " · " + runtime.localizedName("quality", p.quality));
  // Expression terms can become outputs only after solving. Retain the
  // last successful list if a later layout fails or equipment changes.
  let solvedProducts = $state.raw<Product[] | null>(null);
  const products = $derived.by(() => {
    if (solvedProducts) return solvedProducts;
    const items = new Map<string, Product>();
    for (const target of runtime.selectedFactory?.targets ?? []) {
      if ((target.amount ?? 0) <= 0 || typeof target.flow !== "object" || !target.flow.Item) continue;
      const p = { id: target.flow.Item.id, quality: target.flow.Item.quality || "normal" };
      items.set(productKey(p), p);
    }
    return [...items.values()];
  });
  const boxed = $derived(new Set(draft.boxed_outputs.map(productKey)));
  function chooseProduct(p: Product, box: boolean) {
    const next = new Set(boxed);
    if (box) next.add(productKey(p));
    else next.delete(productKey(p));
    setBoxes(products.filter(item => next.has(productKey(item))));
  }
  function setBoxes(items: Product[]) {
    draft.boxed_outputs = items;
    clearCopy();
    error = "";
  }
  const stations = $derived(catalog?.roboports ?? []);
  const station = $derived(stations.find(r => r.name === draft.roboport_name));
  const selectedPole = $derived(catalog?.poles.find(p =>
    p.name === (draft.pole_name === "auto" ? catalog?.default_pole_name : draft.pole_name),
  ));
  const speed = $derived(Math.min(
    selectedBelt?.base_items_per_sec ?? 0,
    catalog?.undergrounds.find(b => b.name === (draft.underground_name === "auto" ?
      selectedBelt?.underground_name : draft.underground_name))?.base_items_per_sec ?? Infinity,
    catalog?.splitters.find(b => b.name === (draft.splitter_name === "auto" ?
      selectedBelt?.splitter_name : draft.splitter_name))?.base_items_per_sec ?? Infinity,
  ) * draft.stack_size);
  const layout = $derived(factorioService("blueprint", null));
  const missing = $derived.by(() => {
    if (!catalog) return "";
    if (!layout.providers.length) return "没有启用蓝图规划器。";
    if (!draft.planner && !layout.selected) return "请先选择蓝图规划器。";
    if (draft.planner && !layout.providers.some(p => p.id === draft.planner)) return "选定的规划器已不可用，请重新选择。";
    return "";
  });

  const backdrop = createBackdropClose(() => (open = false));
  function show(node: HTMLDialogElement) {
    node.showModal();
    return { destroy() { node.close(); } };
  }

  function clearCopy() {
    copied = false;
    fallback = false;
    clearTimeout(copyTimer);
  }

  async function generate() {
    if (!current() || busy || !catalog || missing || !controls?.reportValidity()) return;
    const id = ++request;
    const next = signature;
    busy = "layout";
    clearCopy();
    error = "";
    try {
      const answer = await runtime.generateSelectedFactoryBlueprint({
        ...$state.snapshot(draft), planner: draft.planner || undefined,
      });
      if (!current(id) || signature !== next) return;
      const items = new Map<string, Product>();
      for (const {resource, rate} of answer.ports.target_outputs) {
        if (resource.kind !== "item" || !rate || rate <= 0) continue;
        const product = { id: resource.name, quality: resource.quality || "normal" };
        items.set(productKey(product), product);
      }
      // Retain the project order when the solver chooses a different
      // traversal order for the physical connections.
      const previous = products.filter(p => items.delete(productKey(p)));
      solvedProducts = [...previous, ...items.values()];
      result = answer;
      applied = next;
    } catch (e) {
      if (!current(id) || signature !== next) return;
      result = null;
      error = e instanceof Error ? e.message : String(e);
    } finally {
      if (id === request) busy = null;
    }
  }

  function resetEquipment() {
    draft.roboport_name = "";
    draft.belt_name = draft.underground_name = draft.splitter_name = draft.pole_name = "auto";
    draft.inserter_name = draft.long_inserter_name = draft.output_inserter_name = "auto";
    draft.inserter_quality = draft.pole_quality = "normal";
    draft.stack_size = 1;
  }

  async function load(regenerate: boolean) {
    if (!current()) return;
    const id = ++request;
    busy = "catalog";
    catalog = null;
    clearCopy();
    error = "";
    try {
      const answer = await runtime.getSelectedFactoryBlueprintCatalog(draft.manual_logistics);
      if (!current(id)) return;
      if (!answer.output_container && draft.boxed_outputs.length) setBoxes([]);
      catalog = answer;
      busy = null;
      if (regenerate) {
        await tick();
        if (current(id)) await generate();
      }
    } catch (e) {
      if (!current(id)) return;
      error = e instanceof Error ? e.message : String(e);
      busy = null;
    }
  }

  function reset() {
    const reload = draft.manual_logistics || !catalog;
    draft = defaults();
    error = "";
    clearCopy();
    if (reload) void load(false);
  }

  $effect.pre(() => {
    if (!open) return;
    const next = source;
    if (!next) {
      open = false;
      return;
    }
    untrack(() => {
      if (loaded?.owner !== next.owner) {
        solvedProducts = null;
        draft = defaults();
      }
      loaded = next;
      result = null;
      applied = "";
      void load(true);
    });
    return () => {
      ++request;
      clearTimeout(copyTimer);
    };
  });

  async function copy() {
    if (!current() || !result || dirty || busy || missing) return;
    const id = request;
    const layout = result;
    try {
      await navigator.clipboard.writeText(layout.blueprint_string);
      if (!current(id) || layout !== result || dirty) return;
      copied = true;
      clearTimeout(copyTimer);
      copyTimer = setTimeout(() => (copied = false), 1700);
    } catch {
      if (!current(id) || layout !== result || dirty) return;
      fallback = true;
      await tick();
      if (current(id) && layout === result && !dirty) textBox?.select();
    }
  }

  const entity = (name: string) => runtime.localizedName("entity", name);
</script>

{#if open}
  <dialog aria-label="Factorio 2.1 工厂蓝图" use:show {...backdrop}>
    <div class="workspace">
      <header>
        <div class="heading">
          <span class="eyebrow">工厂蓝图　/　FACTORIO 2.1</span>
          <strong>{factoryName || "生产布局"}</strong>
        </div>
        {#if busy}
          <span class="chip" role="status">{busy === "catalog" ? "读取物流目录…" : "搜索并校验布局…"}</span>
        {:else if result}
          <span class="chip" class:ok={!dirty && result.verification_passed && !result.offsite.length}
            class:warn={dirty || !result.verification_passed || !!result.offsite.length}>
            {dirty ? "参数已修改" : !result.verification_passed ? "含未验证条件" : result.offsite.length ? "部分布置 · 含场外负载" : "静态校验通过"}
          </span>
        {/if}
        <button type="button" class="btn ghost" onclick={() => (open = false)}>关闭</button>
      </header>
      <div class="body">
        <form id="bp-controls" bind:this={controls}
          onsubmit={(e) => { e.preventDefault(); void generate(); }}
          oninput={() => { clearCopy(); error = ""; }}>
          <fieldset disabled={!!busy}>
            <div class="section-head">
              <h3>接驳与覆盖</h3>
              <button class="reset" type="button" onclick={reset}>恢复默认</button>
            </div>
            <div class="fields">
              {#if catalog}
                <label class="wide">蓝图规划器
                  <select bind:value={draft.planner}>
                    <option value="" disabled={!layout.selected}>
                      {layout.selected ? "默认 · " + layout.selected.label : "请选择规划器"}
                    </option>
                    {#if draft.planner && !layout.providers.some(p => p.id === draft.planner)}
                      <option disabled value={draft.planner}>{draft.planner}（未启用）</option>
                    {/if}
                    {#each layout.providers as planner (planner.id)}
                      <option value={planner.id} title={planner.id}>{planner.label}</option>
                    {/each}
                  </select>
                </label>
              {/if}
              {#each ["input_side", "output_side"] as key}
                {@const side = key as "input_side" | "output_side"}
                <label>{side === "input_side" ? "输入侧" : "输出侧（传送带）"}
                  <select bind:value={draft[side]}>
                    <option value="any">不限方向</option>
                    <option value="same">同侧 · 自动</option>
                    <option value="north">北侧（上）</option>
                    <option value="east">东侧（右）</option>
                    <option value="south">南侧（下）</option>
                    <option value="west">西侧（左）</option>
                  </select>
                </label>
              {/each}
              {#if catalog}
                <label class="wide">机器人指令平台
                  <select bind:value={draft.roboport_name} disabled={!stations.length}>
                    <option value="">{stations.length ? "不布置" : "暂无可用平台"}</option>
                    {#each stations as r}
                      <option value={r.name}>{entity(r.name)} · {r.footprint.join("×")}</option>
                    {/each}
                  </select>
                </label>
              {/if}
            </div>
            {#if draft.input_side !== "any" || draft.output_side !== "any"}
              <p>输入包括物品和流体。输出方向仅约束外接传送带。</p>
            {/if}
            {#if station}
              <p>建筑半径 {compactNumber(station.construction_radius)} 格。平台自动联网，覆盖整个生产区的建筑。</p>
            {:else if catalog && !stations.length && !draft.manual_logistics}
              <p>当前里程碑未提供机器人指令平台。可手动指定模组中的可用设备。</p>
            {/if}
            {#if products.length}
              <div class="section-head">
                <h3>目标产物去向</h3>
                {#if products.length > 1 && catalog?.output_container}
                  <button class="reset" type="button" onclick={() => setBoxes(boxed.size === products.length ? [] : products)}>
                    {boxed.size === products.length ? "全部接带" : "全部装箱"}
                  </button>
                {/if}
              </div>
              <div class="products">
                {#each products as product (productKey(product))}
                  {@const chosen = boxed.has(productKey(product))}
                  {@const label = productName(product)}
                  <div class="product" role="group" aria-label={label + "去向"}>
                    <Icon type="item" name={product.id} size={20} />
                    <span title={label}>{label}</span>
                    <button type="button" aria-pressed={!chosen} onclick={() => chooseProduct(product, false)}>传送带</button>
                    <button type="button" aria-pressed={chosen} disabled={!catalog?.output_container}
                      onclick={() => chooseProduct(product, true)}>装箱</button>
                  </div>
                {/each}
              </div>
              {#if catalog && !catalog.output_container}
                <p>当前没有可用的 1×1 储物箱。可检查项目里程碑或手动指定物流设备。</p>
              {:else if catalog?.output_container && boxed.size}
                <p>{boxed.size} 种目标送入{entity(catalog.output_container)}。高流量物品可能分装多箱，请及时取货。</p>
              {/if}
            {/if}
            <div class="section-head"><h3>布局搜索</h3></div>
            <div class="fields">
              <label>最大宽度<input type="number" min="1" max="4294967295" placeholder="不限" bind:value={draft.max_width} /></label>
              <label>最大高度<input type="number" min="1" max="4294967295" placeholder="不限" bind:value={draft.max_height} /></label>
              <label class="wide">额外机器上限<input type="number" min="0" placeholder="不限，填 0 禁止增机" bind:value={draft.max_extra_machines} /></label>
              <label>摆位尝试次数<input type="number" min="0" max="4294967295" placeholder={String(catalog?.default_placement_trials ?? "")} bind:value={draft.placement_trials} /></label>
              <label>布局种子<input type="number" min="0" max="4294967295" placeholder={String(catalog?.default_layout_seed ?? "")} bind:value={draft.layout_seed} /></label>
            </div>
            <p>宽高按格计，包含物流、供电和机器人指令平台。尝试次数设为 0 时仍会搜索规则布局。</p>
            <label class="toggle">
              <input type="checkbox" bind:checked={draft.fixed_beacons} />
              固定每台机器的信标覆盖数
            </label>
            <p>{draft.fixed_beacons ? "保留规划时的覆盖数，允许多台机器共用信标。" : "可增减信标覆盖或调整机器数量，保持各工序的物料投入和产出。实际用电可能变化。"}</p>
            <div class="section-head"><h3>物流设备</h3>
              {#if speed > 0}<span class="mono">{compactNumber(speed)} 件/s</span>{/if}
            </div>
            <label class="toggle">
              <input type="checkbox" checked={draft.manual_logistics}
                onchange={(e) => {
                  draft.manual_logistics = e.currentTarget.checked;
                  resetEquipment();
                  void load(false);
                }} />
              手动指定可用物流设备
            </label>
            {#if draft.manual_logistics}
              <p>显示当前模组的全部物流原型。堆叠和抓取容量仍受工程科技限制。</p>
            {/if}
            {#if catalog}
              <div class="parts">
                <label>
                  <span>传送带</span>
                  <select bind:value={draft.belt_name}>
                    <option value="auto">自动 · {catalog.default_belt_name ? entity(catalog.default_belt_name) : "无"}</option>
                    {#each catalog.belts as b}
                      <option value={b.belt_name}>{entity(b.belt_name)} · {compactNumber(b.base_items_per_sec)}/s</option>
                    {/each}
                  </select>
                </label>
                <label>
                  <span>堆叠层数</span>
                  <select bind:value={draft.stack_size}>
                    {#each Array(Math.max(1, catalog.max_achievable_belt_stack_size)) as _, i}
                      <option value={i + 1}>{i + 1} 层</option>
                    {/each}
                  </select>
                </label>
                <label>
                  <span>电线杆</span>
                  <select bind:value={draft.pole_name}>
                    <option value="auto">自动 · {entity(catalog.default_pole_name)}</option>
                    {#each catalog.poles as pole}
                      <option value={pole.name}>{entity(pole.name)} · {pole.footprint_w}×{pole.footprint_h}</option>
                    {/each}
                  </select>
                </label>
              </div>
              {#if catalog.qualities.length}
                <div class="fields grades">
                  <label>电杆品质
                    <select bind:value={draft.pole_quality}>
                      <option value="normal">普通</option>
                      {#each catalog.qualities as q}
                        <option value={q.name}>{runtime.localizedName("quality", q.name)}</option>
                      {/each}
                    </select>
                  </label>
                  <label>机械臂品质
                    <select bind:value={draft.inserter_quality}>
                      <option value="normal">普通</option>
                      {#each catalog.qualities as q}
                        <option value={q.name}>{runtime.localizedName("quality", q.name)} · ×{compactNumber(q.inserter_speed_multiplier)}</option>
                      {/each}
                    </select>
                  </label>
                </div>
                {#if selectedPole?.supply_radius != null && selectedPole.wire_reach != null
                    && poleGrade?.supply_distance_bonus != null && poleGrade.wire_reach_bonus != null}
                  <p>
                    供电半径 {compactNumber(selectedPole.supply_radius + poleGrade.supply_distance_bonus)} 格 ·
                    接线距离 {compactNumber(selectedPole.wire_reach + poleGrade.wire_reach_bonus)} 格
                  </p>
                {/if}
              {/if}
              <details>
                <summary>地下带、分流器和机械臂</summary>
                <div class="parts">
                  <label><span>地下带</span>
                    <select bind:value={draft.underground_name}>
                      <option value="auto">跟随传送带</option>
                      {#each catalog.undergrounds as part}
                        <option value={part.name}>{entity(part.name)} · 跨 {part.max_underground_gap} 格</option>
                      {/each}
                    </select>
                  </label>
                  <label><span>分流器</span>
                    <select bind:value={draft.splitter_name}>
                      <option value="auto">跟随传送带</option>
                      {#each catalog.splitters as part}
                        <option value={part.name}>{entity(part.name)} · {compactNumber(part.base_items_per_sec)}/s</option>
                      {/each}
                    </select>
                  </label>
                  {#each ["inserter_name", "long_inserter_name", "output_inserter_name"] as key, i}
                    {@const def = [catalog.default_inserter_name, catalog.default_long_inserter_name, catalog.default_output_inserter_name][i]}
                    <label><span>{["短机械臂","长机械臂","出料臂"][i]}</span>
                      <select bind:value={draft[key as "inserter_name" | "long_inserter_name" | "output_inserter_name"]}>
                        <option value="auto">自动{def && (i !== 2 || draft.stack_size > 1) ? " · " + entity(def) : ""}</option>
                        {#if i === 2}<option value="none">沿用短臂</option>{/if}
                        {#each catalog.inserters.filter(arm => arm.reach === (i === 1 ? 2 : 1)) as arm}
                          <option value={arm.name}>{entity(arm.name)} · {compactNumber(armGrade?.inserter_rates[arm.name] ?? arm.estimated_items_per_sec)}/s</option>
                        {/each}
                      </select>
                    </label>
                  {/each}
                </div>
              </details>
            {/if}
            <div class="section-head"><h3>导出选项</h3></div>
            <label class="toggle"><input type="checkbox" bind:checked={draft.pace_recovery} />回收产线定速</label>
            <label class="toggle"><input type="checkbox" bind:checked={draft.include_port_labels} />添加接驳标注</label>
            <label class="toggle"><input type="checkbox" bind:checked={draft.include_sandbox_io} />附带沙盒供料与回收设施</label>
            {#if draft.include_sandbox_io}<p class="warning">含编辑器专用设施，仅用于沙盒测试。</p>{/if}
          </fieldset>
        </form>
        <section class="output" aria-label="蓝图结果" aria-busy={!!busy}>
          {#if error || missing}
            <div class="notice" role="alert">
              <strong>{missing ? "检查蓝图规划器" : catalog ? "生成未完成" : "物流目录读取失败"}</strong>
              <p>{error || missing}</p>
              {#if !catalog}<button type="button" class="btn" onclick={() => load(true)}>重新读取</button>{/if}
            </div>
          {:else if result}
            {#key result}
              <BlueprintResult data={result} {timeScale} />
            {/key}
          {:else}
            <div class="empty">
              {#if selectedBelt}<Icon type="entity" name={selectedBelt.belt_name} size={36} />{/if}
              <strong>{busy ? "正在准备蓝图" : "设置完成后生成蓝图"}</strong>
              <p>在满足物料需求和接口带数的前提下，优先寻找占地小的布局。</p>
            </div>
          {/if}
        </section>
      </div>
      {#if fallback && result && !dirty}
        <label class="fallback">请手动复制完整蓝图
          <textarea readonly bind:this={textBox} value={result.blueprint_string}></textarea>
        </label>
      {/if}
      <footer>
        <span>{dirty ? "显示上次生成的布局，重新生成后可复制。" : "静态校验覆盖实体与连接，产量仍需在游戏中确认。"}</span>
        <button form="bp-controls" class="btn" class:primary={!result || dirty} disabled={!catalog || !!busy || !!missing}>
          {busy === "layout" ? "生成中…" : result ? "重新生成" : "生成蓝图"}
        </button>
        <button type="button" class="btn" class:primary={!!result && !dirty}
          disabled={!result || dirty || !!busy || !!missing} onclick={copy}>{copied ? "已复制" : "复制蓝图字符串"}</button>
      </footer>
    </div>
  </dialog>
{/if}

<style>
  dialog {
    padding: 0; border: 0; background: transparent; color: var(--text); width: min(1370px, 96vw);
    height: min(880px, 94dvh); max-width: none; max-height: none; overflow: visible; margin: auto;
  }
  dialog::backdrop { background: var(--backdrop); }
  .workspace {
    display: flex; flex-direction: column; width: 100%; height: 100%; overflow: hidden;
    border-radius: var(--radius); border: 1px solid var(--line-strong); background: var(--panel); box-shadow: var(--shadow-strong);
  }
  header, footer, .section-head { display: flex; align-items: center; gap: 10px; }
  header, footer { flex-shrink: 0; padding: 12px 18px; }
  header { border-bottom: 1px solid var(--line); }
  .heading { min-width: 0; margin-right: auto; }
  .heading strong { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 16px; margin-top: 2px; }
  footer { border-top: 1px solid var(--line); justify-content: flex-end; }
  footer span { color: var(--muted); margin-right: auto; }
  footer button, header button { flex-shrink: 0; }
  .body { min-height: 0; flex: 1; display: grid; grid-template-columns: 290px minmax(0,1fr); }
  form { min-height: 0; overflow: auto; border-right: 1px solid var(--line); background: var(--panel-elev); }
  fieldset { min-width: 0; margin: 0; padding: 15px; border: 0; }
  fieldset:disabled { opacity: 0.65; }
  .section-head { justify-content: space-between; margin-bottom: 10px; }
  .section-head:not(:first-child) { margin-top: 16px; border-top: 1px solid var(--line); padding-top: 14px; }
  h3 { margin: 0; font-size: 13px; }
  .reset { border: none; background: none; color: var(--muted); padding: 0; cursor: pointer; }
  .reset:hover, summary:hover { color: var(--accent); }
  .fields, .parts { display: grid; gap: 10px; }
  .fields { grid-template-columns: repeat(2,minmax(0,1fr)); }
  .wide { grid-column: span 2; }
  label { min-width: 0; display: grid; gap: 5px; color: var(--muted); }
  input:not([type="checkbox"]), select, textarea {
    width: 100%; min-width: 0; background: var(--input-bg); border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm); padding: 6px 7px; height: 32px;
  }
  input[type="number"] { font-variant-numeric: tabular-nums; }
  .products { display: grid; gap: 6px; }
  .product { display: grid; grid-template-columns: auto minmax(0, 1fr) auto auto; align-items: center; }
  .product span { margin-inline: 6px; overflow-wrap: anywhere; }
  .product button { padding: 5px 8px; border: 1px solid var(--line-strong); background: var(--input-bg); color: var(--muted); }
  .product button:first-of-type { border-radius: 5px 0 0 5px; }
  .product button:last-child { margin-left: -1px; border-radius: 0 5px 5px 0; }
  .product button[aria-pressed="true"] { background: var(--accent-dim); color: var(--accent); border-color: var(--accent); z-index: 1; }
  .product button:disabled { opacity: .5; }
  .product button:hover:not(:disabled) { color: var(--text); }
  .grades { margin-top: 8px; }
  .parts { margin-top: 10px; gap: 7px; }
  .parts label { align-items: center; grid-template-columns: 58px minmax(0,1fr); }
  .toggle { display: flex; align-items: center; gap: 8px; padding-block: 4px; color: var(--text); cursor: pointer; }
  .toggle input { accent-color: var(--accent); width: 14px; height: 14px; margin: 0; }
  details { margin-top: 10px; }
  summary { cursor: pointer; color: var(--muted); padding-block: 3px; }
  p { margin: 6px 0; line-height: 1.6; color: var(--muted); overflow-wrap: anywhere; }
  .warning { color: var(--warn); }
  .output { min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: auto; }
  .empty, .notice { margin: auto; padding: 24px; max-width: 560px; }
  .empty { text-align: center; }
  .empty strong { margin-top: 14px; display: block; font-size: 15px; }
  .notice strong { color: var(--warn); }
  .notice p { white-space: pre-wrap; }
  .fallback { padding: 8px 18px; }
  textarea { height: 55px; resize: none; }
  @media (max-width: 960px) {
    .body { grid-template-columns: 246px minmax(0,1fr); }
    fieldset { padding: 12px; }
    footer span { font-size: 11px; }
  }
  @media (max-width: 700px) {
    .body { display: flex; flex-direction: column-reverse; }
    form { flex: 0 0 32%; border-right: 0; border-top: 1px solid var(--line); }
    .output { flex: 1; }
    footer span { display: none; }
    header,footer { padding: 8px 12px; }
  }
</style>
