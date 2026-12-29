import { mechanicOptions, previewLocalEdit } from '../runtime/client';
import { mechanicKindLabels } from './presentation';
import { selectors, type PrototypeField } from './editor';
import type { SelectorRequest } from '../ui/Selector.svelte';
import type { ConfirmState } from '../ui/WorkspaceDialogs.svelte';
import { diagnosticFrom } from '../diagnostic';
import type { CargoKind, CatalogKind, DualVar, Location, MechanicEntry, MechanicId, EditorFacts, IdWithQuality } from '../runtime/types';
import type { FieldChange, MechanicScope } from '../runtime/mechanic-commands';
import type { EditGuard, runtime as Runtime } from '../runtime/store.svelte';

export type MechanicPickKind = PrototypeField | 'module' | 'beacon' | 'beacon-module';
type PickerOptions = Partial<Pick<SelectorRequest, 'kinds' | 'allowedNames' | 'disposalTilesOnly' | 'initialName' | 'initialQuality'>>;
const preset = (value?: IdWithQuality) => ({ initialName: value?.id, initialQuality: value?.quality });

export interface MechanicFlowSelection {
  title: string;
  initialTab?: string;
  initialName?: string;
  initialQuality?: string;
  allowedNames?: string[];
  onSelectFlow: (flow: DualVar) => void;
}
export interface MechanicEditorHost {
  select(request: SelectorRequest): void;
  confirm(request: ConfirmState): void;
  notice(message: string): void;
}

/** The same effective capacity is used by the picker, menu and clipboard. */
export function moduleSlots(detail: EditorFacts | null, quality: string): number | null {
  if (!detail) return null;
  if (detail.uses_module_effects === false) return 0;
  const override = detail.module_slots_by_quality?.[quality];
  if (typeof override === "number") return override;
  return detail.module_slots ?? 0;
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
      options: PickerOptions = {}) {
      if (!ready()) return;
      pending = null;
      ui.select({kind, title, kinds: [], ...options,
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

  const cargoTitle = (kind: CargoKind) => `选择${mechanicKindLabels[kind]}物品`;
  function pickTransport(direction: CargoKind) {
    const location = { ...runtime.universeAddLocation };
    if (scope.kind !== "universe" || location.kind !== "planet") return;
    const {expected, openSelector} = beginSelection();
    const launch = direction === "rocket-export";
    openSelector("item", cargoTitle(direction), (id, quality) => {
      const cargo = {location, item: {id, quality}};
      return runtime.dispatchUniverse(scope.project, scope.factory,
        launch ? {"add-rocket-export": cargo} : {"add-orbital-drop": cargo}, expected);
    });
  }
  /** One handler per component. Never infer the edited slot from its
   * catalog: e.g. fuel and working fluid may use the very same picker. */
  async function pick(mechanic: MechanicId, role: MechanicPickKind, a?: number, b?: number) {
    const entry = getEntry(mechanic);
    if (!entry) return;
    const m = entry.mechanic;
    const { commands, openSelector, ready, review } = beginSelection(mechanic);
    const workTitle = (label: string) => {
      if (!m.machine?.id) return label;
      return m.modules?.modules.length
        ? label + " · 必要时会换机并移除超出槽位的插件"
        : label + " · 必要时会自动换机";
    };
    try {
      if (role !== "module" && role !== "beacon" && role !== "beacon-module") {
        const field = selectors(m.type).find(f => f.role === role);
        if (!field || m[role] === undefined) return;
        const { catalog, title } = field;
        switch (field.role) {
          case "recipe":
            return openSelector(catalog, workTitle(title),
              (name, quality) => review(commands.recipeEdit(mechanic, name, quality)), preset(m.recipe));
          case "machine": {
            const options: PickerOptions = preset(m.machine);
            if (m.recipe || m.resource !== undefined) {
              const result = await mechanicOptions(runtime.previewRequest(scope), mechanic, "machine");
              if (!ready()) return;
              if (!result || result.kind !== catalog) return showNotice("机制类型已改变，请刷新后重试");
              const label = m.recipe ? "制造机" : "采矿机";
              if (!result.names.length) return showNotice("当前目录没有符合条件的" + label);
              options.allowedNames = result.names;
              options.kinds = [{kind: catalog, label}];
            }
            return openSelector(catalog, title,
              (name, quality) => review(commands.machineEdit(mechanic, name, quality)), options);
          }
          case "tile":
            return openSelector(catalog, title, name => commands.setTile(mechanic, name),
              { kinds: [{kind: catalog, label: "地格"}], initialName: m.tile, disposalTilesOnly: true });
          case "resource": {
            const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "resource");
            return openSelector(catalog, workTitle(title), name => review(commands.resourceEdit(mechanic, name)),
              {kinds: [{kind: catalog, label: "资源"}], allowedNames: options?.names, initialName: m.resource});
          }
          case "fluid": {
            const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "working-fluid");
            return openSelector(catalog, title, name => commands.setFluid(mechanic, name),
              {allowedNames: options?.names, initialName: m.fluid});
          }
          case "item": {
            const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "item");
            return openSelector(catalog, title, (name, quality) => commands.setItem(mechanic, name, quality),
              {allowedNames: options?.names, ...preset(m.item)});
          }
          case "accumulator":
            return openSelector(catalog, title,
              (name, quality) => commands.setAccumulator(mechanic, name, quality), preset(m.accumulator));
          case "process":
            return; // ProcessChoices commits the complete opaque selection.
        }
      }
      switch (role) {
        case "module": {
          const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "module");
          if (!ready()) return;
          if (options && options.kind !== "module") return showNotice("该机制没有插件配置");
          if (options && a != null && a >= options.used && a >= options.slots)
            return showNotice(`插件槽已满（${options.slots} 个）`);
          // 编辑已有槽位：预选当前插件（只改品质也可确认）。
          const currentModule =
            a != null ? m.modules?.modules[a] : undefined;
          openSelector(
            "module",
            options ? "选择插件" : "选择插件（先选择机器）",
            (name, quality) => commands.setModuleSlot(mechanic, a ?? 0, name, quality),
            { allowedNames: options?.names, ...preset(currentModule) },
          );
          break;
        }
        case "beacon": {
          const beacon = a ?? 0;
          const current = m.modules?.beacons[beacon]?.beacon;
          openSelector("beacon", "选择插件塔", (name, quality) =>
            commands
              .moduleMessage(mechanic, {
                "set-beacon": { beacon, value: { id: name, quality } },
              })
              .catch(() => {}),
            preset(current),
          );
          break;
        }
        case "beacon-module": {
          const beacon = a ?? 0;
          const moduleIdx = b ?? 0;
          const beaconCfg = m.modules?.beacons[beacon];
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
            { allowedNames: options.names, ...preset(current) },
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
    const device = m?.machine;
    if (!m || m.fuel === undefined || !device?.id) return;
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
        if (current?.type !== m.type || current.machine?.id !== device.id || current.machine.quality !== device.quality) {
          return showNotice("设备或数据源已更换，请重新选择燃料");
        }
        if (kind === "item") return commands.setFuel(mechanic, {kind, item: {id, quality}});
        // Re-selecting the same fluid must keep a manual heat setting.
        if (fluid !== id) return commands.setFuel(mechanic, {kind, fluid: id});
      }, { allowedNames: names, initialName: initial && names.includes(initial) ? initial : undefined, initialQuality: quality });
    } catch (error) {
      if (ready()) showNotice(diagnosticFrom(error).message);
    }
  }

  /** 添加插件塔：直接打开插件塔选择器（不再先加空配置行），重复插件塔拒绝。 */
  function addBeacon(mechanic: MechanicId) {
    const { commands, openSelector } = beginSelection(mechanic);
    openSelector("beacon", "选择插件塔（添加）", (name, quality) => {
      const existing = getEntry(mechanic)?.mechanic.modules?.beacons ?? [];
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

  // The choice of a silo sets a batch size. It has no quality picker.
  // Bind the buttons to the revision the physical choices were computed on.
  async function launchSilos(mechanic: MechanicId) {
    const guarded = runtime.mechanicCommands(scope, runtime.captureEdit(scope.project));
    const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "launch-silo");
    if (options?.kind !== "launch-silo") throw Error("机制类型已改变，请刷新后重试");
    return { names: options.names, choose: (silo: string) => guarded.setLaunch(mechanic, { silo }) };
  }
  async function loadFlow(entry: MechanicEntry) {
    return (await runtime.loadMechanicPreview(scope, entry)).flows;
  }
  const setLocation = (id: MechanicId, location: Location, expected: EditGuard) =>
    runtime.dispatchUniverse(scope.project, scope.factory, {'set-mechanic-location': {mechanic: id, location}}, expected);
  return {commands, pick, pickTransport, pickFuel, addBeacon, launchSilos, loadFlow, setLocation, cancelPending};
}
export type MechanicActions = ReturnType<typeof createMechanicActions>;
