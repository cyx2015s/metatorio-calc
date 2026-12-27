import { mechanicOptions, previewLocalEdit } from '../runtime/client';
import type { ConfirmState } from '../ui/WorkspaceDialogs.svelte';
import { diagnosticFrom } from '../diagnostic';
import type { CatalogKind, DualVar, Location, Mechanic, MechanicEntry, MechanicId, PrototypeDetail } from '../runtime/types';
import type { FieldChange, MechanicScope } from '../runtime/mechanic-commands';
import type { EditGuard, runtime as Runtime } from '../runtime/store.svelte';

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
  confirm(request: ConfirmState): void;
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
  // The picker closes as soon as a choice is made. A trial outlives that
  // menu, but opening a newer picker supersedes it.
  let selection = 0;
  function cancelPending(mechanic?: MechanicId) {
    if (mechanic == null || pending?.mechanic === mechanic) pending = null;
  }

  // A pending lookup belongs to the current menu. A selector already opened
  // belongs to its captured project, factory and edit revision, even if another
  // tab is selected before the user confirms it.
  function beginSelection(mechanic?: MechanicId) {
    const ticket = pending = { mechanic };
    const session = ++selection;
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
    async function review(edit: FieldChange) {
      const selected = runtime.selectedTarget;
      const current = () => session === selection && sameProject() && selected === runtime.selectedTarget;
      // A late success or failure only belongs to the row we tried. Once
      // shown, confirmation still uses the original server-side edit guard.
      const unchanged = edit.watchSource();
      const relevant = () => current() && unchanged();
      const result = await previewLocalEdit(edit.message, expected).catch(error => {
        if (relevant()) throw error;
      });
      if (!result || !relevant()) return;
      const {machine, removed_modules, cleared_fields, issues} = result;
      if (!removed_modules && !cleared_fields.length && !issues.length) {
        await edit.apply();
        return;
      }
      if (!isCurrent()) return showNotice("已切换工厂，请返回原工厂确认更换。");
      const effects: string[] = [];
      if (machine) effects.push(`换用 ${machine.id}（${machine.quality}）`);
      if (removed_modules) effects.push(`将移除 ${removed_modules} 个插件，从机器末尾的槽位开始。`);
      if (cleared_fields.length) effects.push(`将清空${cleared_fields.join("、")}。`);
      if (issues.length) effects.push("其余配置会保留。以下冲突可能导致求解失败。", ...issues);
      ui.confirm({
        title: "确认更换", message: effects.join("\n"), confirmLabel: "应用更改", expected,
        action: () => {
          if (!current() || !isCurrent()) return showNotice("当前工厂或数据已更换，操作已取消。");
          void edit.apply().catch(error => showNotice(diagnosticFrom(error).message));
        },
      });
    }
    return { commands, openSelector, ready, expected, review };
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
    const workTitle = (label: string) => {
      if (!entry?.mechanic.machine?.id) return label;
      return entry.mechanic.module_config?.modules?.length
        ? label + " · 必要时会换机并移除超出槽位的插件"
        : label + " · 必要时会自动换机";
    };
    const { commands, openSelector, ready, review } = beginSelection(mechanic);
    try {
      switch (kind) {
        case "recipe":
          openSelector(
            "recipe",
            workTitle("选择配方"),
            (name, quality) => review(commands.recipeEdit(mechanic, name, quality)),
            [],
            [],
            undefined,
            entry?.mechanic.recipe?.id,
            entry?.mechanic.recipe?.quality,
          );
          break;
        case "machine":
        case "mining-machine": {
          // The physical pair is checked by the same Rust rules as SetMachine.
          // In particular, a category match does not override a fixed recipe.
          const result = await mechanicOptions(runtime.previewRequest(scope), mechanic, "machine");
          if (!ready()) return;
          if (result?.kind !== kind) return showNotice("机制类型已改变，请刷新后重试");
          const mining = kind === "mining-machine";
          const allowedNames = result.names;
          if (!allowedNames.length) {
            return showNotice(mining ? "当前目录没有符合条件的采矿机" : "当前目录没有符合条件的制造机");
          }
          openSelector(
            kind,
            mining ? "选择采矿机" : "选择机器",
            (name, quality) => review(commands.machineEdit(mechanic, name, quality)),
            [{ kind, label: mining ? "采矿机" : "制造机" }],
            undefined,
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
            (name, quality) => review(commands.machineEdit(mechanic, name, quality)),
            [{ kind: "offshore-pump", label: "抽水机" }],
            undefined,
            undefined,
            entry?.mechanic.machine?.id,
            entry?.mechanic.machine?.quality,
          );
          break;
        }
        case "tile": {
          // 地格抽取与销毁的筛选条件不同。
          const isDispose = entry?.mechanic.type === "tile-dispose";
          openSelector(
            "tile",
            isDispose ? "选择可销毁物品的地格" : "选择地格（决定产出哪种流体）",
            (name) => commands.setTile(mechanic, name),
            [{ kind: "tile", label: "地格" }],
            undefined,
            undefined,
            entry?.mechanic.tile,
            undefined,
            isDispose ? "dispose" : "extract",
          );
          break;
        }
        case "resource": {
          const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "resource");
          openSelector(
            "resource",
            workTitle("选择资源"),
            (name) => review(commands.resourceEdit(mechanic, name)),
            [{ kind: "resource", label: "资源" }],
            undefined,
            options?.names,
            entry?.mechanic.resource,
          );
          break;
        }
        case "fluid": {
          // 按机制类型过滤：流体燃料/流体热有专用标签；发电机/锅炉按流体箱过滤
          const mechKind = entry?.mechanic.type;
          if (mechKind === "fluid-fuel" || mechKind === "fluid-heat") {
            openSelector(
              "fluid",
              mechKind === "fluid-fuel" ? "选择热值流体（燃料）" : "选择提热流体",
              (name) => commands.setFluid(mechanic, name),
              [],
              [mechKind],
            );
            break;
          }
          const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "working-fluid");
          openSelector(
            "fluid",
            "选择流体",
            (name) => commands.setFluid(mechanic, name),
            [],
            undefined,
            options?.names,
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
        case "boiler":
        case "reactor":
        case "fusion-reactor":
        case "solar-panel": {
          const [title, field] = ({
            generator: ["选择发电机", "generator"],
            "fusion-generator": ["选择聚变发电机", "generator"],
            boiler: ["选择锅炉", "boiler"],
            reactor: ["选择反应堆", "reactor"],
            "fusion-reactor": ["选择聚变反应堆", "reactor"],
            "solar-panel": ["选择太阳能板", "solar_panel"],
          } as const)[kind];
          const initial = entry?.mechanic[field];
          openSelector(
            kind,
            title,
            (name, quality) => review(commands.machineEdit(mechanic, name, quality)),
            [],
            [],
            undefined,
            initial?.id,
            initial?.quality,
          );
          break;
        }
        case "accumulator":
          openSelector(
            "accumulator",
            "选择蓄电器",
            (name, quality) => commands.setAccumulator(mechanic, name, quality),
          );
          break;
        case "module": {
          const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "module");
          if (!ready()) return;
          if (options && options.kind !== "module") return showNotice("该机制没有插件配置");
          if (options && a != null && a >= options.used && a >= options.slots)
            return showNotice(`插件槽已满（${options.slots} 个）`);
          // 编辑已有槽位：预选当前插件（只改品质也可确认）。
          const currentModule =
            a != null ? entry?.mechanic.module_config?.modules[a] : undefined;
          openSelector(
            "module",
            options ? "选择插件" : "选择插件（先选择机器）",
            (name, quality) => commands.setModuleSlot(mechanic, a ?? 0, name, quality),
            [],
            [],
            options?.names,
            currentModule?.id,
            currentModule?.quality,
          );
          break;
        }
        case "beacon": {
          const beacon = a ?? 0;
          const current = entry?.mechanic.module_config?.beacons[beacon]?.beacon;
          openSelector("beacon", "选择插件塔", (name, quality) =>
            commands
              .moduleMessage(mechanic, {
                "set-beacon": { beacon, value: { id: name, quality } },
              })
              .catch(() => {}),
            [],
            undefined,
            undefined,
            current?.id,
            current?.quality,
          );
          break;
        }
        case "beacon-module": {
          const beacon = a ?? 0;
          const moduleIdx = b ?? 0;
          const beaconCfg = entry?.mechanic.module_config?.beacons[beacon];
          const beaconModuleCount = beaconCfg?.modules.length ?? 0;
          const current = beaconCfg?.modules[moduleIdx]?.[0];
          const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, {"beacon-module": {beacon}});
          if (!ready()) return;
          if (options?.kind !== "module") return showNotice("该插件塔不存在，请刷新后重试");
          if (moduleIdx >= beaconModuleCount && options.slots > 0 && options.used >= options.slots) {
            return showNotice(`插件塔插件已满（${options.slots} 个槽位）`);
          }
          openSelector(
            "module",
            "选择塔内插件",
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
            options.names,
            current?.id,
            current?.quality,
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

  /** Query the same physical inlet as the native editor, only when opened. */
  async function pickFuel(mechanic: MechanicId) {
    const { commands, openSelector, ready } = beginSelection(mechanic);
    const m = getEntry(mechanic)?.mechanic;
    const device = m && fuelDevice(m);
    if (!m || !device?.id) return;
    try {
      const inlet = await mechanicOptions(runtime.previewRequest(scope), mechanic, "fuel");
      if (!ready()) return;
      if (inlet?.kind !== "item" && inlet?.kind !== "fluid")
        return showNotice("当前设备没有可选的燃料入口");
      const { kind, names } = inlet;
      if (!names.length) {
        return showNotice(kind === "item"
          ? "当前目录没有符合设备要求的物品燃料"
          : "当前目录没有符合设备要求的流体燃料");
      }
      const fuel = m.fuel;
      const item = kind === "item" && fuel?.kind === "item" ? fuel.item : null;
      const fluid = kind === "fluid" && fuel?.kind === "fluid" ? fuel.fluid : undefined;
      const initial = item?.id ?? fluid;
      const quality = item && runtime.catalogIndex?.qualities.includes(item.quality) ? item.quality : undefined;
      openSelector(kind, "选择燃料", (id, quality) => {
        const current = getEntry(mechanic)?.mechanic;
        if (current?.type !== m.type || fuelDevice(current)?.id !== device.id) {
          return showNotice("设备或数据源已更换，请重新选择燃料");
        }
        if (kind === "item") return commands.setFuel(mechanic, {kind, item: {id, quality}});
        // Re-selecting the same fluid must keep a manual heat setting.
        if (fluid !== id) return commands.setFuel(mechanic, {kind, fluid: id});
      }, [], undefined, names, initial && names.includes(initial) ? initial : undefined, quality);
    } catch (error) {
      if (ready()) showNotice(diagnosticFrom(error).message);
    }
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

  async function loadFlow(entry: MechanicEntry) {
    return (await runtime.loadMechanicPreview(scope, entry)).flows;
  }
  const setLocation = (id: MechanicId, location: Location, expected: EditGuard) =>
    runtime.dispatchUniverse(scope.project, scope.factory, {'set-mechanic-location': {mechanic: id, location}}, expected);
  return {commands, pick, pickTransport, pickFuel, addBeacon, loadFlow, setLocation, cancelPending};
}
export type MechanicActions = ReturnType<typeof createMechanicActions>;
