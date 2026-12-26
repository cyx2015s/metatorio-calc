import { allowedModules } from '../runtime/client';
import { diagnosticFrom } from '../diagnostic';
import { itemOf } from '../runtime/types';
import type { CatalogKind, DualVar, Mechanic, MechanicId, PrototypeDetail } from '../runtime/types';
import type { MechanicScope } from '../runtime/mechanic-commands';
import type { runtime as Runtime } from '../runtime/store.svelte';

export type MechanicPickKind = CatalogKind | 'beacon-module';
export interface MechanicSelection {
  kind: CatalogKind;
  title: string;
  kinds: {kind: CatalogKind; label: string}[];
  categoryFilter?: string[];
  tilePurpose?: 'extract' | 'dispose';
  allowedNames?: string[];
  initialName?: string;
  initialQuality?: string;
  onSelect: (name: string, quality: string) => void;
}
export interface MechanicFlowSelection {
  title: string;
  initialTab?: string;
  initialName?: string;
  initialQuality?: string;
  allowedNames?: string[];
  onSelectFlow: (flow: DualVar) => void;
}
export interface MechanicEditorHost {
  select(request: MechanicSelection): void;
  selectFlow(request: MechanicFlowSelection): void;
  notice(message: string): void;
}

/** Used by both the editor's field visibility and the fuel picker. */
export function fuelDevice(m: Mechanic): { kind: CatalogKind; id: string } | null {
  switch (m.type) {
    case 'recipe': return { kind: 'machine', id: m.machine?.id ?? '' };
    case 'mining': return { kind: 'mining-machine', id: m.machine?.id ?? '' };
    case 'boiler': return { kind: 'boiler', id: m.boiler?.id ?? '' };
    case 'reactor':
    case 'fusion-reactor': return { kind: m.type, id: m.reactor?.id ?? '' };
    default: return null;
  }
}

/** A boiler's water inlet and the energy source's fuel inlet are separate. */
export function acceptsFuelFluid(detail: PrototypeDetail | null, fluid: string) {
  return detail?.machine_energy_source === 'fluid' &&
    (!detail.fuel_fluid_filter || detail.fuel_fluid_filter === fluid);
}

/** The same effective capacity is used by the picker, menu and clipboard. */
export function moduleSlots(detail: PrototypeDetail | null, quality: string): number | null {
  if (!detail) return null;
  const tower = detail.kind === "beacon";
  if (!tower && detail.uses_module_effects === false) return 0;
  const override = detail.module_slots_by_quality?.[quality];
  if (typeof override === "number") return override;
  return tower ? detail.beacon_module_slots ?? detail.module_slots : detail.module_slots ?? 0;
}

/** Reusable editor intents. Views emit IDs, without implementing selector policies. */
export function createMechanicActions(runtime: typeof Runtime, scope: MechanicScope, ui: MechanicEditorHost) {

  const commands = runtime.mechanicCommands(scope);
  scope = commands.scope;
  const isCurrent = () => runtime.selectedProjectId === scope.project && (scope.kind === "universe" ? runtime.selectedUniverseId : runtime.selectedFactoryId) === scope.factory;
  const getEntry = (id: MechanicId) => commands.getEntry(id);
  const showNotice = ui.notice;
  let pending: { mechanic?: MechanicId } | null = null;
  function cancelPending(mechanic?: MechanicId) {
    if (mechanic == null || pending?.mechanic === mechanic) pending = null;
  }

  // A pending lookup belongs to the current menu. A selector already opened
  // belongs to its captured project, factory and edit revision, even if another
  // tab is selected before the user confirms it.
  function beginSelection(mechanic?: MechanicId) {
    const ticket = pending = { mechanic };
    const source = runtime.prototypeKey;
    const expected = runtime.captureEdit(scope.project);
    const commands = runtime.mechanicCommands(scope, expected);
    const sameProject = () => scope.project === runtime.selectedProjectId && source === runtime.prototypeKey;
    function ready() {
      if (pending !== ticket || !isCurrent() || !sameProject()) return false;
      const latest = runtime.captureEdit(scope.project);
      return latest.session === expected.session && latest.revision === expected.revision
        && latest.context_generation === expected.context_generation;
    }

    function openSelector(kind: CatalogKind, title: string, onSelect: (name: string, quality: string) => void,
      kinds: {kind: CatalogKind; label: string}[] = [], categoryFilter?: string[], allowedNames?: string[],
      initialName?: string, initialQuality?: string, tilePurpose?: 'extract' | 'dispose') {
      if (!ready()) return;
      pending = null;
      ui.select({kind, title, kinds, categoryFilter, allowedNames, initialName, initialQuality, tilePurpose,
        async onSelect(name, quality) {
          if (!sameProject()) return showNotice("项目或游戏数据已更换，请重新选择");
          try {
            await onSelect(name, quality);
          } catch (error) {
            showNotice(diagnosticFrom(error).message);
          }
        },
      });
    }
    function openFlowSelector(request: MechanicFlowSelection) {
      if (!ready()) return;
      pending = null;
      ui.selectFlow({...request, onSelectFlow(flow) {
        if (!sameProject()) return showNotice("项目或游戏数据已更换，请重新选择");
        request.onSelectFlow(flow);
      }});
    }
    return { commands, openSelector, openFlowSelector, ready, expected };
  }

  function pickTransport(direction: "rocket-export" | "orbital-drop") {
    const location = { ...runtime.universeAddLocation };
    if (scope.kind !== "universe" || location.kind !== "planet") return;
    const {expected, openSelector} = beginSelection();
    const launch = direction === "rocket-export";
    openSelector("item", launch ? "选择火箭发运物品" : "选择轨道投送物品", (id, quality) => {
      const cargo = {location, item: {id, quality}};
      return runtime.dispatchUniverse(scope.project, scope.factory,
        launch ? {"add-rocket-export": cargo} : {"add-orbital-drop": cargo}, expected);
    });
  }
  // ── 机制拾取器分发 ──────────────────────────────────────────────
  async function pick(
    mechanic: MechanicId,
    kind: CatalogKind | "beacon-module",
    a?: number,
    b?: number,
  ) {
    const entry = getEntry(mechanic);
    const { commands, openSelector, ready } = beginSelection(mechanic);
    try {
      switch (kind) {
        case "recipe":
          openSelector(
            "recipe",
            "选择配方",
            (name, quality) => commands.setRecipe(mechanic, name, quality),
            [],
            [],
            undefined,
            entry?.mechanic.recipe?.id,
            entry?.mechanic.recipe?.quality,
          );
          break;
        case "machine": {
          // 机器列表按当前配方的 categories 过滤（组装机/电炉/火箭发射井等）
          const recipeId = entry?.mechanic.recipe?.id;
          const recipe = recipeId ? await runtime.getDetail("recipe", recipeId) : null;
          const filter = recipe?.categories ?? [];
          const allowedNames = recipe?.ingredients?.some(ingredient => ingredient.kind === 'fluid')
            ? (runtime.catalogIndex?.entries ?? []).filter(entry => entry.kind === 'machine' && entry.supports_fluid_input).map(entry => entry.name)
            : undefined;
          openSelector(
            "machine",
            "选择机器",
            (name, quality) => commands.setMachine(mechanic, name, quality),
            [{ kind: "machine", label: "制造机" }],
            filter,
            allowedNames,
            entry?.mechanic.machine?.id,
            entry?.mechanic.machine?.quality,
          );
          break;
        }
        case "offshore-pump": {
          openSelector(
            "offshore-pump",
            "选择抽水机",
            (name, quality) => commands.setMachine(mechanic, name, quality),
            [{ kind: "offshore-pump", label: "抽水机" }],
            undefined,
            undefined,
            entry?.mechanic.machine?.id,
            entry?.mechanic.machine?.quality,
          );
          break;
        }
        case "tile": {
          // 地格：抽取与销毁的判据不同，标题与动作跟着变。
          const isDispose = entry?.mechanic.type === "tile-dispose";
          openSelector(
            "tile",
            isDispose ? "选择可销毁物品的地格" : "选择地格（决定产出哪种流体）",
            (name) =>
              isDispose
                ? commands.setTileDisposeTile(mechanic, name)
                : commands.setTileExtractTile(mechanic, name),
            [{ kind: "tile", label: "地格" }],
            undefined,
            undefined,
            entry?.mechanic.tile,
            undefined,
            isDispose ? "dispose" : "extract",
          );
          break;
        }
        case "mining-machine": {
          // 采矿机列表按当前资源的 category 过滤
          const resource = entry?.mechanic.resource;
          const filter = resource
            ? (await runtime.getDetail("resource", resource))?.categories ?? []
            : [];
          openSelector(
            "mining-machine",
            "选择采矿机",
            (name, quality) => commands.setMachine(mechanic, name, quality),
            [{ kind: "mining-machine", label: "采矿机" }],
            filter,
            undefined,
            entry?.mechanic.machine?.id,
            entry?.mechanic.machine?.quality,
          );
          break;
        }
        case "resource": {
          // 资源列表按当前采矿机的 resource_categories 过滤
          const machineId = entry?.mechanic.machine?.id;
          const filter = machineId
            ? (await runtime.getDetail("mining-machine", machineId))?.categories ?? []
            : [];
          openSelector(
            "resource",
            "选择资源",
            (name) => commands.setResource(mechanic, name),
            [{ kind: "resource", label: "资源" }],
            filter,
            undefined,
            entry?.mechanic.resource,
          );
          break;
        }
        case "fluid": {
          // 按机制类型过滤：流体燃料/流体热有专用标签；发电机/锅炉按流体箱过滤
          const mechKind = entry?.mechanic.type;
          if (mechKind === "fluid-fuel") {
            openSelector(
              "fluid",
              "选择热值流体（燃料）",
              (name) => commands.setFluidFuel(mechanic, name),
              [],
              ["fluid-fuel"],
            );
            break;
          }
          if (mechKind === "fluid-heat") {
            openSelector(
              "fluid",
              "选择提热流体",
              (name) => commands.setFluidHeat(mechanic, name),
              [],
              ["fluid-heat"],
            );
            break;
          }
          const entityId =
            mechKind === "generator"
              ? entry?.mechanic.generator?.id
              : mechKind === "boiler"
                ? entry?.mechanic.boiler?.id
                : undefined;
          const filter = entityId ? await fluidFilterOf(mechKind, entityId) : [];
          openSelector(
            "fluid",
            "选择流体",
            (name) => commands.setFluid(mechanic, name),
            [],
            [],
            filter,
          );
          break;
        }
        case "item": {
          // 按机制类型过滤物品：变质/种植/燃料/发射
          const mechKind = entry?.mechanic.type;
          const filter =
            entry?.transport ? [] : mechKind === "virtual-science" ? ["science-pack"] : mechKind === "spoil"
              ? ["spoilable"]
              : mechKind === "plant"
                ? ["plantable"]
                : mechKind === "item-fuel"
                  ? ["fuel"]
                  : mechKind === "item-launch"
                    ? ["launchable"]
                    : [];
          const title =
            mechKind === "virtual-science" ? "选择科研包" : mechKind === "spoil"
              ? "选择会变质的物品"
              : mechKind === "plant"
                ? "选择种子"
                : mechKind === "item-fuel"
                  ? "选择燃料"
                  : mechKind === "item-launch"
                    ? "选择发射物品"
                    : "选择物品";
          openSelector(
            "item",
            title,
            (name, quality) => commands.setItem(mechanic, name, quality),
            [],
            filter,
            undefined,
            entry?.mechanic.item?.id,
            entry?.mechanic.item?.quality,
          );
          break;
        }
        case "generator":
        case "fusion-generator":
          openSelector(
            kind,
            kind === "fusion-generator" ? "选择聚变发电机" : "选择发电机",
            (name, quality) => commands.setGenerator(mechanic, name, quality),
            [],
            [],
            undefined,
            entry?.mechanic.generator?.id,
            entry?.mechanic.generator?.quality,
          );
          break;
        case "boiler":
          openSelector(
            "boiler",
            "选择锅炉",
            (name, quality) => commands.setBoiler(mechanic, name, quality),
            [],
            [],
            undefined,
            entry?.mechanic.boiler?.id,
            entry?.mechanic.boiler?.quality,
          );
          break;
        case "reactor":
        case "fusion-reactor":
          openSelector(
            kind,
            kind === "fusion-reactor" ? "选择聚变反应堆" : "选择反应堆",
            (name, quality) => commands.setReactor(mechanic, name, quality),
            [],
            [],
            undefined,
            entry?.mechanic.reactor?.id,
            entry?.mechanic.reactor?.quality,
          );
          break;
        case "solar-panel":
          openSelector(
            "solar-panel",
            "选择太阳能板",
            (name, quality) => commands.setSolarPanel(mechanic, name, quality),
            [],
            [],
            undefined,
            entry?.mechanic.solar_panel?.id,
            entry?.mechanic.solar_panel?.quality,
          );
          break;
        case "accumulator":
          openSelector(
            "accumulator",
            "选择蓄电器",
            (name, quality) => commands.setAccumulator(mechanic, name, quality),
          );
          break;
        case "module": {
          // 机器插件：按机器允许的插件鉴权（类别 + 效果类型 + 配方开关）
          // 过滤；添加前校验槽数。
          const machineId = entry?.mechanic.machine?.id;
          const detailKind = entry?.mechanic.type === "mining" ? "mining-machine" : "machine";
          const filled = entry?.mechanic.module_config?.modules.length ?? 0;
          if (machineId && a != null && a >= filled) {
            const detail = await runtime.getDetail(detailKind, machineId);
            if (!ready()) return;
            const slots = moduleSlots(detail, entry?.mechanic.machine?.quality ?? "normal");
            if (slots == null) return showNotice("设备或游戏数据不可用，请重新选择");
            if (a >= slots) return showNotice(`插件槽已满（${slots} 个）`);
          }
          const recipeId = entry?.mechanic.type === "recipe" ? (entry?.mechanic.recipe?.id ?? null) : null;
          const allowed = machineId
            ? await allowedModules(detailKind, machineId, recipeId, runtime.effectiveContextId)
            : [];
          // 已选机器但鉴权后无可用插件：用不可能匹配的哨兵让选择器显示空。
          const allowedNames =
            machineId && allowed.length === 0 ? [""] : allowed.length > 0 ? allowed : undefined;
          // 编辑已有槽位：预选当前插件（只改品质也可确认）。
          const currentModule =
            a != null ? entry?.mechanic.module_config?.modules[a] : undefined;
          openSelector(
            "module",
            machineId ? "选择插件" : "选择插件（先选择机器）",
            (name, quality) => commands.setModuleSlot(mechanic, a ?? 0, name, quality),
            [],
            [],
            allowedNames,
            currentModule?.id,
            currentModule?.quality,
          );
          break;
        }
        case "beacon": {
          const beacon = a ?? 0;
          openSelector("beacon", "选择插件塔", (name, quality) =>
            commands
              .moduleMessage(mechanic, {
                "set-beacon": { beacon, value: { id: name, quality } },
              })
              .catch(() => {}),
          );
          break;
        }
        case "beacon-module": {
          const beacon = a ?? 0;
          const moduleIdx = b ?? 0;
          const beaconCfg = entry?.mechanic.module_config?.beacons[beacon];
          const beaconModuleCount = beaconCfg?.modules.length ?? 0;
          // 添加新塔内插件前校验：总数量 ≤ 插件塔插件槽数 × 插件塔数量。
          if (moduleIdx >= beaconModuleCount && beaconCfg) {
            const detail = await runtime.getDetail("beacon", beaconCfg.beacon.id);
            if (!ready()) return;
            const slots = moduleSlots(detail, beaconCfg.beacon.quality);
            if (slots == null) return showNotice("插件塔或游戏数据不可用，请重新选择");
            const beaconSlots = slots * beaconCfg.count;
            const total = beaconCfg.modules.reduce((sum, [, count]) => sum + count, 0);
            if (beaconSlots > 0 && total >= beaconSlots) {
              showNotice(`插件塔插件已满（${beaconSlots} 个槽位）`);
              break;
            }
          }
          // 塔内插件按该插件塔允许的插件鉴权过滤（类别 + 效果类型；与机器同理）
          const beaconId = beaconCfg?.beacon.id;
          const allowed = beaconId
            ? await allowedModules("beacon", beaconId, null, runtime.effectiveContextId)
            : [];
          // 已选插件塔但鉴权后无可用插件：用不可能匹配的哨兵让选择器显示空。
          const allowedNames =
            beaconId && allowed.length === 0 ? [""] : allowed.length > 0 ? allowed : undefined;
          openSelector(
            "module",
            beaconId ? "选择塔内插件" : "选择塔内插件（先选择插件塔）",
            (name, quality) => {
              const value = { id: name, quality };
              if (moduleIdx >= beaconModuleCount) {
                commands
                  .moduleMessage(mechanic, { "add-beacon-module": { beacon, module: value } })
                  .catch(() => {});
              } else {
                commands
                  .moduleMessage(mechanic, {
                    "set-beacon-module": { beacon, module: moduleIdx, value },
                  })
                  .catch(() => {});
              }
            },
            [],
            [],
            allowedNames,
          );
          break;
        }
        default:
          break;
      }
    } catch (error) {
      if (ready()) showNotice(diagnosticFrom(error).message);
    }
  }

  /** 发电机/锅炉允许的流体（流体箱 filter；无则空 = 不限制）。 */
  async function fluidFilterOf(mechKind: string | undefined, entityId: string): Promise<string[]> {
    const detailKind = mechKind === "generator" ? "generator" : "boiler";
    const detail = await runtime.getDetail(detailKind, entityId);
    return detail?.fluid_filter ? [detail.fluid_filter] : [];
  }

  /** 燃料按设备能量源筛选。流体显热和按热值燃烧使用不同的条件。 */
  async function pickFuel(mechanic: MechanicId) {
    const { commands, openSelector, openFlowSelector, ready } = beginSelection(mechanic);
    const m = getEntry(mechanic)?.mechanic;
    if (!m) return;
    const device = fuelDevice(m);
    const source = runtime.prototypeKey;
    const sameDevice = () => {
      const entry = getEntry(mechanic);
      const current = entry && fuelDevice(entry.mechanic);
      return source === runtime.prototypeKey && current?.kind === device?.kind && current?.id === device?.id;
    };
    if (device?.id) {
      const detail = await runtime.getDetail(device.kind, device.id);
      if (!ready() || !sameDevice()) return;
      const categories = detail?.burner_fuel_categories ?? [];
      const energySource = m.type === "fusion-reactor" ? "burner" : detail?.machine_energy_source;
      if (energySource === "burner" || categories.length > 0) {
        // burner 机器：只允许物品燃料（有热值），且（无类别限制 或 类别匹配）。
        const allowedNames = (runtime.catalogIndex?.entries ?? [])
          .filter(
            (candidate) =>
              candidate.kind === "item" &&
              candidate.fuel_value_j != null &&
              candidate.fuel_value_j > 0 &&
              (categories.length === 0 ||
                candidate.fuel_categories.some((category) => categories.includes(category))),
          )
          .map((candidate) => candidate.name);
        // Selector treats an empty allowlist as unrestricted. A burner also
        // cannot accept the arbitrary resources offered by the flow picker.
        if (!allowedNames.length) return showNotice("当前目录没有符合设备要求的物品燃料");
        const item = m.fuel?.kind === "item" ? m.fuel.item : undefined;
        return openSelector("item", "选择燃料", (id, quality) => {
          if (!sameDevice()) return showNotice("设备或数据源已更换，请重新选择燃料");
          return commands.setFuel(mechanic, {kind: "item", item: {id, quality}});
        }, [], undefined, allowedNames, item?.id, item?.quality);
      } else if (energySource === "fluid" && detail) {
        const category = detail.burns_fluid === false ? "fluid-heat" : "fluid-fuel";
        const allowedNames = (runtime.catalogIndex?.entries ?? [])
          .filter(candidate => candidate.kind === "fluid" &&
            acceptsFuelFluid(detail, candidate.name) && candidate.categories.includes(category))
          .map((candidate) => candidate.name);
        // An empty allowedNames means "unrestricted" in Selector.
        if (!allowedNames.length) return showNotice("当前目录没有符合设备要求的流体燃料");
        return openSelector("fluid", "选择燃料", fluid => {
          if (!sameDevice()) return showNotice("设备或数据源已更换，请重新选择燃料");
          commands.setFuel(mechanic, {kind: "fluid", fluid}).catch(() => {});
        }, [], undefined, allowedNames, m.fuel?.kind === "fluid" ? m.fuel.fluid : undefined);
      }
    }
    openFlowSelector({
      title: "选择燃料",
      onSelectFlow: (flow) => {
        if (!sameDevice()) return showNotice("设备或数据源已更换，请重新选择燃料");
        const item = itemOf(flow);
        if (item) {
          // 物品燃料：带品质。
          commands.setFuel(mechanic, { kind: "item", item }).catch(() => {});
          return;
        }
        if (flow !== null && typeof flow === "object" && "Fluid" in flow) {
          const fluid = (flow as { Fluid: { name: string } }).Fluid.name;
          commands.setFuel(mechanic, { kind: "fluid", fluid }).catch(() => {});
          return;
        }
        commands.setFuel(mechanic, null).catch(() => {});
      },
    });
  }

  /** 添加插件塔：直接打开插件塔选择器（不再先加空配置行），重复插件塔拒绝。 */
  function addBeacon(mechanic: MechanicId) {
    const { commands, openSelector } = beginSelection(mechanic);
    openSelector("beacon", "选择插件塔（添加）", (name, quality) => {
      const existing = getEntry(mechanic)?.mechanic.module_config?.beacons ?? [];
      // 重复按 IdWithQuality 判等：同种插件塔不同品质允许并存
      if (
        existing.some(
          (beacon) => beacon.beacon.id === name && beacon.beacon.quality === quality,
        )
      ) {
        showNotice(`插件塔 ${name}（${runtime.localizedName("quality", quality)}）已添加，不能重复`);
        return;
      }
      commands
        .moduleMessage(mechanic, { "add-beacon": { beacon: { id: name, quality } } })
        .catch(() => {});
    });
  }

  async function loadFlow(id: number, mechanic: import('../runtime/types').Mechanic) {
    if (scope.kind !== 'universe') return runtime.loadMechanicFlow(scope.project, scope.factory, id, mechanic);
    const preview = await runtime.loadUniversePreview(scope.project, scope.factory);
    const entry = preview.mechanics.find(e => e.id === id);
    if (entry?.error) throw new Error(entry.error);
    return (entry?.flows ?? []).map(f => ({flow: f.flow.flow, location: f.flow.location, amount: f.amount ?? NaN}));
  }
  const setLocation = (id: number, location: import('../runtime/types').Location) => runtime.dispatchUniverse(scope.project, scope.factory, {'set-mechanic-location': {mechanic: id, location}});
  return {commands, pick, pickTransport, pickFuel, addBeacon, loadFlow, setLocation, cancelPending};
}
export type MechanicActions = ReturnType<typeof createMechanicActions>;
