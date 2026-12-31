<script module lang="ts">
  import type { CatalogKind, IdWithQuality } from "$lib/runtime/types";

  export type SelectorRequest = {
    kind: CatalogKind;
    title: string;
    kinds: { kind: CatalogKind; label: string }[];
    inherit?: { label: string; active: boolean; apply: () => void };
    allowedNames?: string[];
    /** 品质与名称共同决定合法性时，保留完整组合。 */
    allowedChoices?: IdWithQuality[];
    initialName?: string;
    initialQuality?: string;
    onSelect: (name: string, quality: string) => void;
    onPickKind?: (kind: CatalogKind, name: string, quality: string) => void;
    respectAccessibility?: boolean;
    projectDefaults?: boolean;
    multiLevelTechOnly?: boolean;
  };

  export type OpenSelectorFn = (
    request: Omit<SelectorRequest, "kinds"> & { kinds?: SelectorRequest["kinds"] },
  ) => void;

  // 只在本次运行中记住最近选择的原型名。每次展示仍使用当前目录与可达性过滤。
  const recentFlows = new Map<string, string[]>();
</script>

<script lang="ts">
  // 原型/流选择器：
  // - 目录模式（flowMode=false）：复刻原始实现——大组分 tab、小组换行，
  //   筛选/分组/排序全部前端本地（索引由后端一次性下发并缓存），悬停显示卡片。
  // - 流模式（flowMode=true）：选择 DualVar 流（物品/流体/实体走目录，
  //   电/热/火箭运力直接添加）。
  //
  // 新增流时沿用品质栏的当前选择，点击即添加。编辑已有条目时保留确认步骤。
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { createBackdropClose } from "./modal-backdrop";
  import {
    dismissHover,
    hoverOpenDelay,
    markHoverActive,
    markHoverInactive,
    registerHoverDismiss,
  } from "./hover-controller";
  import { acceptsQuality } from "$lib/catalog";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import HoverIcon from "./HoverIcon.svelte";
  import Icon from "./Icon.svelte";
  import HoverCard from "./HoverCard.svelte";
  import RichText from "./RichText.svelte";
  import FlowRef from "./FlowRef.svelte";
  import { normalizeSearch, richTextPlain } from "$lib/rich-text";
  import { exactFlowKey } from "$lib/flow-key";
  import { flowPreset, flowTabs, matchesResource, type FlowTab } from "$lib/mechanics/flow-selection";
  import type { DualVar, IndexEntry } from "$lib/runtime/types";
  import {
    accessibleKind,
    accessibleKindFor as catalogAccessibleKindFor,
    accessibleName,
  } from "$lib/runtime/types";

  let {
    kind,
    title,
    kindOptions = [],
    flowMode = false,
    inherit,
    allowedNames,
    allowedChoices,
    respectAccessibility = true,
    projectDefaults = false,
    multiLevelTechOnly = false,
    initialFlow,
    initialName: catalogName,
    initialQuality: catalogQuality,
    onSelect,
    onSelectFlow,
    onPickKind,
    onClose,
  }: {
    kind: CatalogKind;
    title: string;
    kindOptions?: { kind: CatalogKind; label: string }[];
    flowMode?: boolean;
    inherit?: SelectorRequest["inherit"];
    /** 来自当前行的物理选择范围。省略时不过滤，空数组没有候选。 */
    allowedNames?: string[];
    allowedChoices?: SelectorRequest["allowedChoices"];
    /** 按项目可达性过滤（不可达条目隐藏）；项目"无视可达性"时自动跳过。
     *  需要完全不受可达性约束的调用方置 false。 */
    respectAccessibility?: boolean;
    projectDefaults?: boolean;
    /** 仅显示"可多次研究"的科技（无限科技选择器用）：max_level 为
     *  null（无限）或 >= 2；普通/单次研究科技隐藏。 */
    multiLevelTechOnly?: boolean;
    onSelect?: (name: string, quality: string) => void;
    onSelectFlow?: (flow: DualVar) => void;
    /** 目录模式（含多分类页签）选中时回调，额外返回当前分类 kind——
     *  用于"选择里程碑/标记可达"这类需要按原型类型构造对象的场景；
     *  存在时优先于 onSelect。 */
    onPickKind?: (kind: CatalogKind, name: string, quality: string) => void;
    onClose: () => void;
    initialFlow?: DualVar;
    initialName?: string;
    initialQuality?: string;
  } = $props();

  const directFlows: Partial<Record<FlowTab, string>> = {
    electricity: "Electricity",
    heat: "Heat",
    "rocket-slot": "RocketSlotCapacity",
    "rocket-weight": "RocketWeightCapacity",
  };

  // 每次挂载的选择器对应一次独立编辑会话：props 仅初始化一次本地草稿，切换编辑对象需通过 {#key} 重建。
  let activeKind = $state<CatalogKind>(untrack(() => kind));
  const preset = untrack(() => flowPreset(initialFlow));
  const initialName = $derived(preset?.name ?? catalogName);
  const initialQuality = $derived(preset?.quality ?? catalogQuality);
  let flowTab = $state<FlowTab>(preset?.tab ?? "item");
  const namesByQuality = $derived.by(() => {
    if (!allowedChoices) return null;
    const groups = new Map<string, Set<string>>();
    for (const { id, quality } of allowedChoices) {
      let names = groups.get(quality);
      if (!names) {
        names = new Set();
        groups.set(quality, names);
      }
      names.add(id);
    }
    return groups;
  });
  // Preserve catalog order and shortcut numbers, even when some grades are disabled.
  const qualities = $derived.by(() => {
    const catalog = runtime.catalogIndex?.qualities;
    return catalog?.length ? catalog : [...(namesByQuality?.keys() ?? [])];
  });
  // 空槽里随占位 ID 携带的品质没有约束力。新选项随目录加载取首个合法品质，
  // 已有选择（包括失效引用）和用户手选的品质都必须保留，不能静默改写。
  const presetQuality = $derived(initialName === "" ? undefined : initialQuality);
  let pickedQuality = $state<string>();
  const quality = $derived(pickedQuality ?? presetQuality
    ?? qualities.find(q => !namesByQuality || namesByQuality.has(q)) ?? "normal");
  const choicesAtQuality = $derived(namesByQuality?.get(quality));
  let query = $state("");
  let activeGroup = $state<string | null>(null);
  let loading = $state(false);
  let searchBox = $state<HTMLInputElement | null>(null);
  let bodyEl = $state<HTMLDivElement | null>(null);
  /** 已选中（待确认）的条目名；null = 未选。 */
  let selected = $state<string | null>(untrack(() => initialName || null));
  let highlightedIndex = $state(-1);

  let hover = $state<{ kind: string; name: string } | null>(null);
  let hoverPos = $state({ x: 0, y: 0 });
  let hoverDetail = $state<import("$lib/runtime/types").PrototypeDetail | null>(null);
  const selectorBackdrop = createBackdropClose(() => onClose());

  // 目录模式下用 activeKind；流模式下仅 item/fluid/entity 走目录
  let catalogKind = $derived(
    flowMode
      ? flowTab === "virtual-science" ? "item" : flowTab === "item" || flowTab === "fluid" || flowTab === "entity"
        ? (flowTab as CatalogKind)
        : null
      : activeKind,
  );
  let entries = $derived(
    catalogKind
      ? (runtime.catalogIndex?.entries ?? []).filter((entry) => entry.kind === catalogKind
          && (!namesByQuality || choicesAtQuality?.has(entry.name))
          && (!flowMode || flowTab !== "virtual-science" || entry.categories.includes("science-pack")))
      : [],
  );
  let groups = $derived([...new Set(entries.map((entry) => entry.group))]);
  let searching = $derived(query.trim().length > 0);
  const resources = $derived(runtime.catalogIndex?.process_menu?.resources ?? []);
  const tabs = $derived(flowTabs.filter(tab => tab.id !== "resource" || resources.length > 0 || preset?.tab === "resource"));
  const resourceMode = $derived(flowMode && flowTab === "resource");
  const selectedResource = $derived.by(() => {
    if (!resourceMode || preset?.tab !== "resource" || !initialFlow) return;
    const key = exactFlowKey(initialFlow);
    return resources.find(resource => exactFlowKey({ Resource: resource }) === key);
  });
  const visibleResources = $derived.by(() => {
    const needle = query.trim().toLowerCase();
    return needle ? resources.filter(row => matchesResource(row, needle)) : resources;
  });
  // 仅在目录或筛选上下文变化时重建索引，避免每次按键重复遍历。
  let searchIndex = $derived(entries.map((entry) => ({ entry, keys: [
    normalizeSearch(entry.name),
    normalizeSearch(entry.localized_name, (kind, name) => runtime.localizedName(kind, name)),
    normalizeSearch(entry.localized_name), // 内嵌原型 ID 也作为别名参与检索。
    entry.tile?.fluid ? normalizeSearch(`${entry.tile.fluid} ${runtime.localizedName("fluid", entry.tile.fluid)}`) : "",
  ] })));
  let searchNeedle = $derived(normalizeSearch(query));

  // ── 可达性过滤 ──────────────────────────────────────────────────
  // 选中项目"无视可达性"时不拉取也不过滤；否则惰性拉取可达性快照
  // （`kind/name` 集合）。未就绪（null）时不过滤，避免误隐藏。
  let accessibleKeys = $state<Set<string> | null>(null);
  $effect(() => {
    const allAccessible = projectDefaults ? runtime.projectDefaults?.settings.all_accessible : runtime.allAccessible;
    accessibleKeys = null;
    if (respectAccessibility && !allAccessible) {
      let active = true;
      runtime.ensureAccessibility(projectDefaults ? null : runtime.selectedTarget).then((nodes) => {
        if (!active) return;
        accessibleKeys =
          nodes == null
            ? null
            : new Set(
                nodes.map((node) => `${accessibleKind(node)}/${accessibleName(node)}`),
              );
      });
      return () => { active = false; };
    }
  });
  /** 目录 kind → 可达性 kind（见 types.accessibleKindFor；无对应则不过滤）。 */
  const accessibleKindFor = catalogAccessibleKindFor;

  let allowedNameSet = $derived(allowedNames != null ? new Set(allowedNames) : null);

  let visible = $derived(
    (searching
      ? searchIndex.filter(({ keys }) => !!searchNeedle && keys.some((key) => key.includes(searchNeedle))).map(({ entry }) => entry)
      : activeGroup
        ? entries.filter((entry) => entry.group === activeGroup)
        : entries
    ).filter((entry) => {
      if (allowedNameSet && !allowedNameSet.has(entry.name)) {
        return false;
      }
      // 无限科技选择器：只保留可多次研究的科技——无限（max=null），
      // 或 max_level > 最低等级（有实际多级研究空间）。
      if (multiLevelTechOnly && entry.kind === "technology") {
        const max = entry.technology_max_level;
        const base = entry.technology_base_level;
        if (max != null && max <= base) return false;
      }
      if (respectAccessibility && accessibleKeys != null) {
        const mapped = accessibleKindFor(entry.kind);
        if (mapped != null && !accessibleKeys.has(`${mapped}/${entry.name}`)) return false;
      }
      return true;
    }),
  );
  let bySubgroup = $derived(groupBySubgroup(visible));
  let flatVisible = $derived(
    searching || catalogKind === "tile"
      ? visible
      : bySubgroup.flatMap((section) => section.items),
  );
  let highlightedEntry = $derived(
    highlightedIndex >= 0 && highlightedIndex < flatVisible.length
      ? flatVisible[highlightedIndex]
      : null,
  );
  const choiceCount = $derived(resourceMode ? visibleResources.length : flatVisible.length);
  let isDirect = $derived(flowMode && flowTab in directFlows);
  let heatGrade = $state<number | undefined>(preset?.heat);
  let invalidGrade = $derived(flowTab === "heat" && heatGrade != null &&
    (!Number.isFinite(heatGrade) || heatGrade <= 15));
  let directFlow = $derived<DualVar>(
    flowTab === "heat" && heatGrade != null && !invalidGrade
      ? { HeatAt: { temperature: heatGrade } }
      : (directFlows[flowTab] as DualVar),
  );
  // 品质适用的场景：目录模式且 kind 支持品质；流模式下 item/entity 页签。
  let qualityApplies = $derived(
    (flowMode
      ? flowTab === "item" || flowTab === "entity"
      : catalogKind != null && acceptsQuality(catalogKind)),
  );
  // 精简目录可能没有品质表。只有目录明确排除原品质时才要求重选。
  const unavailableQuality = $derived(
    qualityApplies && ((qualities.length > 0 && !qualities.includes(quality))
      || (namesByQuality !== null && !choicesAtQuality)),
  );
  // 仅剩一种品质时，修复旧引用仍需显式选择。选完后保留确认按钮。
  const hasQuality = $derived(
    qualityApplies && (qualities.length > 1 || (qualities.length === 1 &&
      (unavailableQuality || pickedQuality != null || namesByQuality !== null))),
  );
  /** 编辑模式（更改目标/外部输入时预置了初始条目/品质）：
   *  预置不算"点过"，自动确认按"两个都没点过"判定。 */
  const presetMode = $derived(initialFlow != null || !!initialName || presetQuality != null);
  const quickAdd = $derived(flowMode && !presetMode);
  const recentKey = $derived(runtime.effectiveContextId + "/" + flowTab);
  const recent = $derived.by(() => {
    if (!quickAdd || searching || activeGroup) return [];
    const names = recentFlows.get(recentKey) ?? [];
    return names.flatMap((name) => {
      const entry = visible.find((item) => item.name === name);
      return entry ? [entry] : [];
    });
  });
  let selectedEntry = $derived(
    selected ? visible.find((entry) => entry.name === selected) ?? null : null,
  );
  /** 当前品质的本地化名（normal 或未选中时不展示）。 */
  let qualityLabel = $derived(
    quality !== "normal" ? runtime.localizedName("quality", quality) : "",
  );

  function groupBySubgroup(list: IndexEntry[]): { subgroup: string; items: IndexEntry[] }[] {
    const map = new Map<string, IndexEntry[]>();
    for (const entry of list) {
      const key = entry.subgroup || "其他";
      const arr = map.get(key) ?? [];
      arr.push(entry);
      map.set(key, arr);
    }
    return [...map.entries()].map(([subgroup, items]) => ({ subgroup, items }));
  }

  $effect(() => {
    searchBox?.focus();
  });

  $effect(() => {
    const len = choiceCount;
    if (untrack(() => highlightedIndex) >= len) {
      highlightedIndex = len > 0 ? len - 1 : -1;
    }
  });

  // 上下文变化时重新拉取索引。
  $effect(() => {
    void runtime.prototypeKey;
    loading = true;
    let alive = true;
    untrack(() => runtime.loadCatalogIndex()).then(() => {
      if (alive) loading = false;
    });
    return () => {
      alive = false;
    };
  });

  // 悬停详情（防抖由缓存兜底，首次 hover 拉取一次；仅依赖条目本身，不随坐标变化重拉）。
  $effect(() => {
    if (!hover) {
      hoverDetail = null;
      return;
    }
    const { kind: entryKind, name: entryName } = hover;
    void runtime.prototypeKey;
    let alive = true;
    hoverDetail = null;
    runtime.getDetail(entryKind, entryName).then((detail) => {
      if (alive) hoverDetail = detail;
    });
    return () => {
      alive = false;
    };
  });

  function resetView() {
    selectionVersion++;
    selectionError = "";
    activeGroup = null;
    query = "";
    selected = null;
    highlightedIndex = -1;
  }

  function labelOf(entry: IndexEntry): string {
    return richTextPlain(entry.localized_name || entry.name, (kind, name) => runtime.localizedName(kind, name)).trim();
  }

  function toggleSelect(name: string) {
    if (selected === name) {
      selected = null;
      return;
    }
    selected = name;
    if (quickAdd || !hasQuality || (!presetMode && pickedQuality != null)) {
      confirm();
    }
  }

  /** 点击品质 chip（仅在有品质时出现）：设定品质；条目已选中且非编辑
   *  模式时"物品+品质"齐了，直接确认。 */
  function pickQuality(name: string, autoConfirm = true) {
    if (namesByQuality) {
      const choices = namesByQuality.get(name);
      if (!choices) return;
      if (selected && !choices.has(selected)) selected = null;
      highlightedIndex = -1;
      activeGroup = null;
      closeSelectorHover();
    }
    pickedQuality = name;
    if (autoConfirm && selected && !presetMode) {
      confirm();
    }
  }

  // 流体的温度范围需要异步读取。关闭、换页或重复点击时丢弃过期的结果。
  let selectionVersion = 0;
  let selectionError = $state("");
  onDestroy(() => { selectionVersion++; });

  async function confirm() {
    if (!selected || !selectedEntry || unavailableQuality) return;
    if (flowMode && onSelectFlow) {
      const version = ++selectionVersion;
      const source = runtime.prototypeKey;
      const name = selected;
      selectionError = "";
      const result = await buildCatalogFlow(name);
      if (!result || version !== selectionVersion || name !== selected || source !== runtime.prototypeKey) return;
      if ("error" in result) {
        selected = null;
        selectionError = result.error;
        return;
      }
      if (quickAdd) {
        const previous = recentFlows.get(recentKey) ?? [];
        recentFlows.set(recentKey, [name, ...previous.filter((item) => item !== name)].slice(0, 5));
      }
      commitFlow(result.flow);
      return;
    }
    if (onPickKind) {
      onPickKind(activeKind, selected, quality);
    } else {
      onSelect?.(selected, quality);
    }
    onClose();
  }

  /** 双击：立即提交。 */
  function commitFast(name: string) {
    selected = name;
    confirm();
  }

  async function buildCatalogFlow(name: string): Promise<{ flow: DualVar } | { error: string } | null> {
    switch (flowTab) {
      case "virtual-science":
        return { flow: { VirtualScience: name } };
      case "item":
        return { flow: { Item: { id: name, quality } } };
      case "fluid": {
        // 同一流体的温区由行上的温度编辑器维护。仅新选流体需要目录默认值。
        if (typeof initialFlow === "object" && initialFlow.Fluid?.name === name) return { flow: initialFlow };
        const detail = await runtime.getEditorFacts("fluid", name);
        if (!detail) return { error: `无法读取流体「${name}」的原型，请检查游戏数据后重试。` };
        const temperature = detail.fluid_temperature_range;
        if (!temperature || temperature.length !== 2 || !temperature.every(Number.isFinite) || temperature[0] > temperature[1]) {
          return { error: `流体「${name}」没有有效的温度范围，请检查游戏数据。` };
        }
        return { flow: { Fluid: { name, temperature } } };
      }
      case "entity":
        return { flow: { Entity: { id: name, quality } } };
      default:
        return null;
    }
  }

  function commitFlow(flow: DualVar) {
    if (!onSelectFlow || invalidGrade) return;
    onSelectFlow(flow);
    onClose();
  }

  function confirmResource() {
    // A local name can match several namespaces or versions.
    if (highlightedIndex < 0 && searching && visibleResources.length !== 1) return;
    const resource = visibleResources[highlightedIndex] ?? (searching ? visibleResources[0] : selectedResource);
    if (resource) commitFlow({ Resource: resource });
  }

  const hoverToken = Symbol("selector-hover");
  let hoverOpenTimer: ReturnType<typeof setTimeout> | undefined;
  let hoverLeaveTimer: ReturnType<typeof setTimeout> | undefined;
  let hoverRafId: number | undefined;
  let pendingHoverPos: { x: number; y: number } | null = null;
  let pendingHoverTarget: { kind: string; name: string } | null = null;
  let inHoverLeaveBuffer = false;
  let insideHoverCard = false;

  function cancelHoverRaf() {
    if (hoverRafId != null) {
      cancelAnimationFrame(hoverRafId);
      hoverRafId = undefined;
    }
    pendingHoverPos = null;
  }

  function closeSelectorHover() {
    clearTimeout(hoverOpenTimer);
    hoverOpenTimer = undefined;
    clearTimeout(hoverLeaveTimer);
    hoverLeaveTimer = undefined;
    cancelHoverRaf();
    pendingHoverTarget = null;
    inHoverLeaveBuffer = false;
    insideHoverCard = false;
    if (hover) {
      hover = null;
      markHoverInactive(hoverToken);
    }
  }

  function keepHover() {
    clearTimeout(hoverLeaveTimer);
    hoverLeaveTimer = undefined;
    inHoverLeaveBuffer = false;
    insideHoverCard = true;
  }

  function leaveHoverCard() {
    insideHoverCard = false;
    leaveHover();
  }

  function leaveHover() {
    clearTimeout(hoverOpenTimer);
    hoverOpenTimer = undefined;
    pendingHoverTarget = null;
    cancelHoverRaf();
    if (!hover) return;
    inHoverLeaveBuffer = true;
    clearTimeout(hoverLeaveTimer);
    hoverLeaveTimer = setTimeout(() => {
      hoverLeaveTimer = undefined;
      closeSelectorHover();
    }, 180);
  }

  onDestroy(closeSelectorHover);
  onMount(() => {
    dismissHover();
    return registerHoverDismiss(closeSelectorHover);
  });

  function scheduleHoverPos(x: number, y: number) {
    pendingHoverPos = { x, y };
    if (hoverRafId == null) {
      hoverRafId = requestAnimationFrame(() => {
        hoverRafId = undefined;
        if (pendingHoverPos && !inHoverLeaveBuffer && !insideHoverCard) {
          hoverPos = pendingHoverPos;
        }
        pendingHoverPos = null;
      });
    }
  }

  function showHover(event: MouseEvent, entry: IndexEntry) {
    clearTimeout(hoverLeaveTimer);
    hoverLeaveTimer = undefined;
    inHoverLeaveBuffer = false;
    insideHoverCard = false;

    if (hover?.kind === entry.kind && hover.name === entry.name) {
      scheduleHoverPos(event.clientX, event.clientY);
      return;
    }

    if (pendingHoverTarget?.kind === entry.kind && pendingHoverTarget.name === entry.name) {
      scheduleHoverPos(event.clientX, event.clientY);
      return;
    }

    clearTimeout(hoverOpenTimer);
    hoverOpenTimer = undefined;
    pendingHoverTarget = { kind: entry.kind, name: entry.name };
    cancelHoverRaf();
    hoverPos = { x: event.clientX, y: event.clientY };

    const delay = hoverOpenDelay();
    if (delay <= 0) {
      pendingHoverTarget = null;
      dismissHover();
      hover = { kind: entry.kind, name: entry.name };
      markHoverActive(hoverToken);
    } else {
      hoverOpenTimer = setTimeout(() => {
        hoverOpenTimer = undefined;
        const target = pendingHoverTarget;
        pendingHoverTarget = null;
        if (!target) return;
        dismissHover();
        hover = target;
        markHoverActive(hoverToken);
      }, delay);
    }
  }

  function scrollHighlightedIntoView() {
    void tick().then(() => {
      bodyEl
        ?.querySelector<HTMLElement>('[data-kbd-active="true"]')
        ?.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
  }

  function handleQualityShortcut(event: KeyboardEvent): boolean {
    if (!event.altKey || event.ctrlKey || event.metaKey || !hasQuality) return false;
    const digit = /^[1-5]$/.test(event.key)
      ? Number(event.key)
      : /^Digit([1-5])$/.test(event.code)
        ? Number(event.code.slice(5))
        : 0;
    if (digit < 1 || digit > qualities.length) return false;
    event.preventDefault();
    event.stopPropagation();
    pickQuality(qualities[digit - 1], false);
    return true;
  }

  function onSearchKeydown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (handleQualityShortcut(event)) return;
    if (event.key === "ArrowDown") {
      if (choiceCount === 0) return;
      event.preventDefault();
      highlightedIndex =
        highlightedIndex < 0 ? 0 : (highlightedIndex + 1) % choiceCount;
      scrollHighlightedIntoView();
      return;
    }
    if (event.key === "ArrowUp") {
      if (choiceCount === 0) return;
      event.preventDefault();
      highlightedIndex =
        highlightedIndex <= 0 ? choiceCount - 1 : highlightedIndex - 1;
      scrollHighlightedIntoView();
      return;
    }
    if (event.key === "Enter") {
      if (resourceMode) {
        event.preventDefault();
        event.stopPropagation();
        confirmResource();
        return;
      }
      // Never replace an invalid saved pair with an unrelated first result.
      const fallback = initialFlow != null || (namesByQuality && presetMode) ? null : flatVisible[0];
      const target = highlightedEntry ?? (searching ? flatVisible[0] : selectedEntry ?? fallback);
      if (target) {
        event.preventDefault();
        event.stopPropagation();
        commitFast(target.name);
      }
    }
  }

  function onKeydown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (handleQualityShortcut(event)) return;
    const target = event.target as HTMLElement | null;
    const typing =
      !!target &&
      (target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement);
    if (event.key === "Escape") {
      event.stopPropagation();
      onClose();
      return;
    }
    // E 键确认（与游戏一致）：输入框里 e 是打字字符，不触发。
    // 品质+物品都点过时默认已自动确认，E 用于只选了物品/直接确认的场景；
    // 无品质模式下点击即确认，E 确认当前悬停（或第一条）条目。
    if (event.key === "e" || event.key === "E") {
      if (typing) return;
      event.stopPropagation();
      if (isDirect) {
        commitFlow(directFlow);
      } else if (resourceMode) {
        confirmResource();
      } else if (selected) {
        confirm();
      } else if ((quickAdd || !hasQuality) && visible.length > 0) {
        const hovered = hover && visible.some((entry) => entry.name === hover?.name);
        selected = hovered ? hover!.name : visible[0].name;
        confirm();
      }
      return;
    }
    if (
      event.key === "Enter" &&
      !typing &&
      !(target instanceof HTMLButtonElement) &&
      selected &&
      !isDirect
    ) {
      event.stopPropagation();
      confirm();
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<div class="backdrop" role="button" tabindex="0" {...selectorBackdrop}>
  <div
    class="modal"
    role="dialog"
    aria-modal="true"
    aria-label={title}
    tabindex="-1"
  >
    <div class="modal-head">
      <div class="modal-title">
        {title}
        {#if loading}<span class="spinner"></span>{/if}
      </div>
      {#if inherit}
        {@const source = inherit}
        <button class="btn ghost" disabled={source.active} onclick={() => {
          source.apply();
          onClose();
        }}>{source.active ? "已跟随设备" : "跟随设备"} · {source.label}</button>
      {/if}
      <button class="btn ghost" title="关闭选择器（Esc）" onclick={onClose}>关闭</button>
    </div>

    {#if flowMode}
      <div class="kind-tabs">
        {#each tabs as option (option.id)}
          <button
            class:active={flowTab === option.id}
            class="tab"
            title={`选择${option.label}类流`}
            onclick={() => {
              flowTab = option.id;
              resetView();
            }}
          >{option.label}</button>
        {/each}
      </div>
    {:else if kindOptions.length > 0}
      <div class="kind-tabs">
        {#each kindOptions as option (option.kind)}
          <button
            class:active={activeKind === option.kind}
            class="tab"
            title={`浏览${option.label}目录`}
            onclick={() => {
              activeKind = option.kind;
              resetView();
            }}
          >{option.label}</button>
        {/each}
      </div>
    {/if}

    {#if !isDirect}
      <input
        bind:this={searchBox}
        bind:value={query}
        class="search"
        placeholder={resourceMode ? "搜索资源标识、命名空间或版本…" : "搜索名称或内部 ID，按 Enter 选择…"}
        title={resourceMode ? "用上下键选中资源，按 Enter 确认" : "按内部 id 或中文名搜索原型"}
        aria-label={resourceMode ? "搜索扩展资源" : "搜索原型"}
        spellcheck="false"
        oninput={() => {
          highlightedIndex = -1;
          selectionVersion++;
          selectionError = "";
        }}
        onkeydown={onSearchKeydown}
      />
      {#if selectionError}<div role="alert" class="selection-error">{selectionError}</div>{/if}

      {#if hasQuality}
        <div class="quality-row">
          <span class="q-label">{unavailableQuality ? "当前品质不可用，请重选" : quickAdd ? "按此品质添加" : "品质"}</span>
          {#each qualities as q (q)}
            <button
              class:active={quality === q && !unavailableQuality}
              class="q-chip"
              disabled={namesByQuality !== null && !namesByQuality.has(q)}
              aria-pressed={quality === q && !unavailableQuality}
              aria-label={runtime.localizedName("quality", q)}
              onclick={() => pickQuality(q)}
            >
              <HoverIcon {projectDefaults} type="quality" name={q} size={22} detailKind="quality" title={runtime.localizedName("quality", q)} />
              <span class="q-name"><RichText text={runtime.richName("quality", q)} /></span>
            </button>
          {/each}
        </div>
      {/if}

      {#if !searching && groups.length > 1}
        <div class="group-tabs">
          {#each groups as group (group)}
            <button
              class:active={activeGroup === group}
              class="gtab"
              title={`${runtime.localizedName("item-group", group)}（${group}）`}
              aria-label={runtime.localizedName("item-group", group)}
              onclick={() => {
                activeGroup = activeGroup === group ? null : group;
                highlightedIndex = -1;
              }}
            >
              <Icon
                type="item-group"
                name={group}
                size={30}
                title={runtime.localizedName("item-group", group)}
              />
              <span>{runtime.localizedName("item-group", group)}</span>
            </button>
          {/each}
        </div>
      {/if}
    {/if}

    <div class="body" bind:this={bodyEl}>
      {#if isDirect}
        <div class="direct-panel">
          <FlowRef flow={directFlow} size={40} />
          <div class="direct-copy">
            {#if flowTab === "heat"}
              <label>温度（℃）
                <input type="number" step="any" placeholder="不限" bind:value={heatGrade} aria-invalid={invalidGrade} />
              </label>
              <small>{invalidGrade ? "请填入高于 15 ℃ 的温度，或留空。" : "外供取最高温度，需求取最低温度。留空表示不限。"}</small>
            {:else}
              <small>{initialFlow != null ? "确认所选的流" : "点击添加该流"}</small>
            {/if}
          </div>
          <button class="btn primary" disabled={invalidGrade} onclick={() => commitFlow(directFlow)}>{initialFlow != null ? "确定" : "添加"}</button>
        </div>
      {:else if resourceMode}
        {#if !loading && preset?.tab === "resource" && initialFlow && !selectedResource}
          <div class="selection-error">当前工艺未声明 <FlowRef flow={initialFlow} />，请重新选择。</div>
        {/if}
        <div class="search-list">
          {#each visibleResources as resource, i (resource)}
            <button
              class="row"
              class:active={selectedResource === resource}
              aria-pressed={selectedResource === resource}
              class:kbd-active={i === highlightedIndex}
              data-kbd-active={i === highlightedIndex ? "true" : undefined}
              title={`标识 ${resource.id} · 命名空间 ${resource.namespace} · 契约版本 ${resource.revision}`}
              onclick={() => commitFlow({ Resource: resource })}
            >
              <Icon type="flow" name="Resource" size={28} suppressTitle />
              <span class="row-name">{resource.id}</span>
              <span class="row-sub">{resource.namespace}</span>
              <span>v{resource.revision}</span>
            </button>
          {:else}
            <div class="empty">{loading ? "加载中…" : "没有匹配的扩展资源"}</div>
          {/each}
        </div>
      {:else if visible.length === 0}
        <div class="empty">
          {loading
            ? "加载中…"
            : namesByQuality && unavailableQuality
              ? "请先选择可用的品质"
              : allowedNameSet?.size === 0
                ? "当前行没有可用的原型"
                : "没有匹配的原型"}
        </div>
      {:else if searching || catalogKind === "tile"}
        <div class="search-list">
          {#each visible as entry (entry.kind + entry.name)}
            {@const isKbdActive = highlightedEntry?.kind === entry.kind && highlightedEntry?.name === entry.name}
            <button
              class="row"
              aria-label={labelOf(entry)}
              class:active={selected === entry.name}
              class:kbd-active={isKbdActive}
              data-kbd-active={isKbdActive ? "true" : undefined}
              onclick={() => toggleSelect(entry.name)}
              ondblclick={() => commitFast(entry.name)}
              onmousemove={(event) => showHover(event, entry)}
              onmouseleave={leaveHover}
            >
              <Icon type={entry.icon_type} name={entry.name} size={28} suppressTitle />
              <span class="row-name"><RichText text={entry.localized_name || entry.name} /></span>
              {#if entry.tile}
                <span class="tile-use">
                  {#if entry.tile.fluid}<Icon type="fluid" name={entry.tile.fluid} size={20} suppressTitle /><span>→ {runtime.localizedName("fluid",entry.tile.fluid)}</span>{/if}
                  {#if entry.tile.destroys_dropped_items}<span>可销毁物品</span>{/if}
                </span>
              {/if}
              {#if entry.localized_name}<span class="row-sub">{entry.name}</span>{/if}
              {#if entry.subgroup && !entry.localized_name}
                <span class="row-sub"><RichText text={runtime.richName("item-subgroup", entry.subgroup)} /></span>
              {/if}
            </button>
          {/each}
        </div>
      {:else}
        {#if recent.length}
          <div class="recent" role="group" aria-label="最近使用">
            <span>最近使用</span>
            {#each recent as entry (entry.name)}
              <button class="btn" aria-label={"最近使用的" + labelOf(entry)} onclick={() => commitFast(entry.name)}>
                <Icon type={entry.icon_type} name={entry.name} size={22} suppressTitle />
                <span>{labelOf(entry)}</span>
              </button>
            {/each}
          </div>
        {/if}
        {#each bySubgroup as section (section.subgroup)}
          <div class="subgroup">
            <div class="sg-label"><RichText text={runtime.richName("item-subgroup", section.subgroup)} /></div>
            <div class="sg-items">
              {#each section.items as entry (entry.kind + "/" + entry.name)}
                {@const isKbdActive = highlightedEntry?.kind === entry.kind && highlightedEntry?.name === entry.name}
                <button
                  class="icon-btn"
                  class:active={selected === entry.name}
                  class:kbd-active={isKbdActive}
                  data-kbd-active={isKbdActive ? "true" : undefined}
                  aria-label={labelOf(entry)}
                  onclick={() => toggleSelect(entry.name)}
                  ondblclick={() => commitFast(entry.name)}
                  onmousemove={(event) => showHover(event, entry)}
                  onmouseleave={leaveHover}
                >
                  <Icon type={entry.icon_type} name={entry.name} size={34} suppressTitle />
                </button>
              {/each}
            </div>
          </div>
        {/each}
      {/if}
    </div>

    {#if hasQuality && !quickAdd}
      <div class="modal-foot">
        <span class="foot-hint">
          {selectedEntry
            ? `已选：${labelOf(selectedEntry)}${qualityLabel ? `（${qualityLabel}）` : ""}`
            : presetMode ? "选择条目与品质后确认" : "选择条目与品质，或双击条目使用当前品质"}
        </span>
        <div class="foot-actions">
          <button class="btn ghost" onclick={onClose}>取消</button>
          <button
            class="btn primary"
            title="按 E 或 Enter 确认"
            onclick={confirm}
            disabled={!selectedEntry || unavailableQuality}
          >
            确定{selectedEntry
              ? ` · ${labelOf(selectedEntry)}${qualityLabel ? `（${qualityLabel}）` : ""}`
              : ""}
          </button>
        </div>
      </div>
    {/if}
  </div>
</div>

{#if hover}
  <HoverCard
    {projectDefaults}
    kind={hover.kind}
    detail={hoverDetail}
    x={hoverPos.x}
    y={hoverPos.y}
    {quality}
    hint={quickAdd ? "单击添加 · Alt+1~5 切换品质" : hasQuality ? "点击选中 · 双击或 Enter 确认 · Alt+1~5 切换品质" : "点击选择 · Enter/E 确认"}
    onEnter={keepHover}
    onLeave={leaveHoverCard}
  />
{/if}

<style>
  .tile-use { display: inline-flex; align-items: center; gap: 5px; font-size: 11px; color: var(--muted); }

  .selection-error { color: var(--danger); padding-top: 6px; }

  .backdrop {
    position: fixed;
    z-index: 40;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 24px;
    background: var(--backdrop);
    backdrop-filter: blur(6px);
  }

  .modal {
    width: min(700px, 100%);
    min-width: 0;
    overflow-y: auto;
    max-height: min(760px, calc(100vh - 48px));
    display: flex;
    flex-direction: column;
    padding: 16px;
    background: var(--surface-glass, var(--panel));
    backdrop-filter: blur(12px);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }

  .modal > :not(.body) { flex-shrink: 0; }

  .modal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-bottom: 12px;
    padding-bottom: 11px;
    border-bottom: 1px solid var(--line);
  }

  .modal-title {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    overflow: hidden;
    font-size: 14px;
    font-weight: 700;
    letter-spacing: 0.02em;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .spinner {
    width: 10px;
    height: 10px;
    border: 1px solid var(--line-strong);
    border-top-color: var(--text);
    border-radius: 50%;
    animation: spin 700ms linear infinite;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }

  .kind-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 2px;
    padding: 3px;
    margin-bottom: 8px;
    background: var(--input-bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .tab {
    min-height: 27px;
    padding: 0 9px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    border-radius: 3px;
    font-size: 12px;
    cursor: pointer;
    transition: color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .tab:hover {
    color: var(--text);
    background: var(--card-hover);
  }

  .tab.active {
    color: var(--accent-ink);
    background: var(--accent);
    font-weight: 700;
  }

  .search {
    width: 100%;
    min-height: 34px;
    padding: 0 10px;
    margin-bottom: 9px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 12px;
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      box-shadow var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .search::placeholder {
    color: var(--faint);
  }

  .search:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .quality-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px;
    margin-bottom: 9px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--line);
  }

  .q-label {
    margin-right: 4px;
    color: var(--faint);
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .q-chip {
    min-height: 28px;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 1px 8px 1px 2px;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    border-radius: 999px;
    cursor: pointer;
    transition: color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .q-chip:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }

  .q-chip:hover:not(:disabled) {
    color: var(--text);
    background: var(--card-hover);
    border-color: var(--line);
  }

  .q-chip.active {
    color: var(--text);
    background: var(--accent-dim);
    border-color: var(--accent-line);
  }

  .q-name {
    font-size: 12px;
  }

  .group-tabs {
    max-height: 108px;
    overflow-y: auto;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px;
    padding: 6px 0 8px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }

  .gtab {
    display: flex;
    flex: 0 0 auto;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    padding: 3px 10px 3px 4px;
    font-size: 12px;
    background: var(--input-bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    cursor: pointer;
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      box-shadow var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .gtab span {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .gtab:hover {
    border-color: var(--line-strong);
    background: var(--card-hover);
  }

  .gtab.active {
    background: var(--accent-dim);
    border-color: var(--accent);
    box-shadow: inset 0 0 0 1px var(--accent);
  }

  .body {
    flex: 1 1 auto;
    min-height: min(120px, 26vh);
    overflow-y: auto;
    padding-right: 2px;
  }

  .recent {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    color: var(--muted);
    font-size: 12px;
  }
  .recent .btn {
    padding-inline: 4px 8px;
    border-color: var(--line);
    max-width: 10em;
  }
  .recent .btn span { overflow: hidden; text-overflow: ellipsis; }

  .subgroup {
    padding: 8px 0 10px;
  }

  .sg-label {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
    padding-bottom: 4px;
    border-bottom: 1px solid var(--line);
    color: var(--faint);
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .sg-items {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(42px, 1fr));
    gap: 5px;
  }

  .sg-items .icon-btn {
    width: 100%;
    height: 46px;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    background: var(--input-bg);
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      box-shadow var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .sg-items .icon-btn:hover {
    border-color: var(--line-strong);
    background: var(--card-hover);
  }

  .sg-items .icon-btn.active {
    background: var(--accent-dim);
    border-color: var(--accent);
    box-shadow: inset 0 0 0 1px var(--accent), 0 0 0 1px var(--accent);
  }

  .sg-items .icon-btn.kbd-active {
    border-color: var(--focus);
    background: var(--card-hover);
    box-shadow: 0 0 0 1.5px var(--focus);
  }

  .sg-items .icon-btn.active.kbd-active {
    box-shadow: inset 0 0 0 1px var(--accent), 0 0 0 2px var(--focus);
  }

  .search-list {
    display: grid;
    gap: 2px;
  }

  .row {
    width: 100%;
    min-height: 40px;
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 4px 7px;
    color: var(--text);
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    text-align: left;
    cursor: pointer;
    transition: background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .row:hover {
    background: var(--card-hover);
    border-color: var(--line);
  }

  .row.active {
    background: var(--accent-dim);
    border-color: var(--accent-line);
  }

  .row.kbd-active {
    background: var(--card-hover);
    border-color: var(--focus);
    box-shadow: inset 2px 0 0 var(--focus);
  }

  .row-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    font-size: 11.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .row-sub {
    flex: 0 1 auto;
    overflow: hidden;
    color: var(--faint);
    font-family: var(--mono);
    font-size: 11px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .empty {
    padding: 36px 12px;
    color: var(--faint);
    font-size: 11.5px;
    text-align: center;
  }

  .direct-panel {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px;
    background: var(--input-bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .direct-copy {
    flex: 1;
    display: grid;
    gap: 2px;
  }


  .direct-copy small {
    color: var(--muted);
    font-size: 12px;
  }

  .modal-foot {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-top: 12px;
    padding: 10px 4px 0;
    border-top: 1px solid var(--line);
  }

  .foot-hint {
    min-width: 0;
    overflow: hidden;
    color: var(--muted);
    font-size: 12px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .foot-actions {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    gap: 6px;
  }

  @media (max-height: 600px) {
    .backdrop { padding: 8px; }
    .modal { max-height: calc(100vh - 16px); padding: 10px; }
    .modal-head, .quality-row { margin-bottom: 6px; padding-bottom: 5px; }
    .group-tabs { max-height: 80px; padding-block: 4px; }
    .gtab { gap: 4px; padding: 2px 6px 2px 3px; }
    .gtab :global(.icon) { max-width: 24px; max-height: 24px; }
    .kind-tabs { gap: 1px; }
    .tab { min-height: 26px; padding-inline: 5px; }
  }
  @media (max-width: 640px) {
    .foot-hint {
      display: none;
    }
  }

</style>
