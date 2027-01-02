import { physicalFlows } from './rates.ts';
import { isSelectedScope, scopeMessage, type ScopeAddress } from '../runtime/scope.ts';
import { mechanicOptions, previewLocalEdit } from '../runtime/client';
import { selectors, mechanicKindLabels, type PrototypeField, type Selector } from './editor';
import type { SelectorRequest } from '../ui/Selector.svelte';
import type { ConfirmState } from '../ui/WorkspaceDialogs.svelte';
import { diagnosticFrom } from '../diagnostic';
import type { CatalogKind, Mechanic, Location, MechanicEntry, MechanicId, EditorFacts, IdWithQuality } from '../runtime/types';
import { prototypeSelection, type FieldChange } from '../runtime/mechanic-commands';
import type { EditGuard, runtime as Runtime } from '../runtime/store.svelte';

import type { NewMechanic_Deserialize as NewMechanic } from "../runtime/bindings";
import { processLabel, type ProcessOption } from "./processes";
import { routeLabel, type Endpoints } from "./item-route";
import { locationKey, locationLabel } from "./located";

export type ProcessPlacement = Partial<Endpoints> & {tile?: string; input?: number};

/** Preview and edit consume exactly the same field list. */
export function processPreset(kind: Mechanic["type"], option: ProcessOption, placement: ProcessPlacement, item?: IdWithQuality) {
  const {tile, peer, input} = placement;
  const value = tile ? {...option.process, tile} : option.process;
  const fields: NonNullable<NewMechanic["fields"]> = [{select: { role:"process", value }}];
  if (item) fields.push({ select: {role:"item", value:item} });
  if (peer) fields.push({"set-peer":peer});
  if (input != null) fields.push({"set-temperature":{input}});
  return {kind, fields};
}
export type Replacement = { entry: MechanicEntry; expected: EditGuard; title: string };
type ReferenceField = Exclude<Selector, {role: "process"}>;
export type MechanicPickKind = Exclude<PrototypeField, "process"> | 'module' | 'beacon' | 'beacon-module';
type PickerOptions = Partial<Pick<SelectorRequest, 'kinds' | 'allowedNames' | 'allowedChoices' | 'inherit' | 'initialName' | 'initialQuality'>>;
const preset = (value?: IdWithQuality) => ({ initialName: value?.id, initialQuality: value?.quality });

export interface MechanicEditorHost {
  select(request: SelectorRequest): void;
  confirm(request: ConfirmState): void;
  notice(message: string): void;
  processEditor?(key: ProcessOption["process"]): {label:string; open:()=>void} | undefined;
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
export function createMechanicActions(runtime: typeof Runtime, scope: ScopeAddress, ui: MechanicEditorHost) {

  const commands = runtime.mechanicCommands(scope);
  scope = commands.scope;
  const isCurrent = () => isSelectedScope(scope, runtime);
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
  function beginSelection(mechanic?: MechanicId, replacing?: Replacement) {
    const ticket = pending = { mechanic };
    const target = runtime.selectedAddress;
    const destinationAtOpen = mechanic == null ? runtime.locations.entries : undefined;
    const location = replacing ? replacing.entry.location : destinationAtOpen;
    const session = ++selection;
    const source = runtime.prototypeKey;
    const expected = replacing?.expected ?? runtime.captureEdit(scope.project);
    const commands = runtime.mechanicCommands(scope, expected);
    const sameProject = () => scope.project === runtime.selectedProjectId && source === runtime.prototypeKey;
    // No row owns a new choice yet. Switching its destination cancels
    // the intent, including a late reply from an earlier lookup.
    const destination = () => mechanic != null || (session === selection &&
      isCurrent() && target === runtime.selectedAddress &&
      destinationAtOpen === runtime.locations.entries);
    function ready() {
      if (pending !== ticket || !isCurrent() || !sameProject() || !destination()) return false;
      const latest = runtime.captureEdit(scope.project);
      return latest.session === expected.session && (replacing || latest.revision === expected.revision)
        && latest.context_generation === expected.context_generation;
    }

    function openSelector(kind: CatalogKind, title: string, onSelect: (name: string, quality: string) => void,
      options: PickerOptions = {}) {
      if (!ready()) return;
      pending = null;
      const guarded = async (apply: () => void) => {
        if (!destination()) return showNotice("新增地点或工厂已更换，请重新选择");
        if (!sameProject()) return showNotice("项目或游戏数据已更换，请重新选择");
        try {
          await apply();
        } catch (error) {
          showNotice(diagnosticFrom(error).message);
        }
      };
      const inherit = options.inherit;
      ui.select({kind, title, kinds: [], ...options,
        inherit: inherit && {...inherit, apply: () => guarded(inherit.apply)},
        onSelect: (name, quality) => guarded(() => onSelect(name, quality)),
      });
    }
    async function review(edit: FieldChange) {
      const selected = runtime.selectedAddress;
      const current = () => session === selection && sameProject() && selected === runtime.selectedAddress;
      // A late success or failure only belongs to the row we tried. Once
      // shown, confirmation still uses the original server-side edit guard.
      const unchanged = edit.watchSource();
      const relevant = () => current() && unchanged();
      const result = await previewLocalEdit(edit.message, expected).catch(error => {
        if (relevant()) throw error;
      });
      if (!result?.changed || !relevant()) return;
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

    // A preset binds every field and its destination before opening a picker.
    // Replacement keeps the original row guard even across unrelated edits.
  async function place(template: NewMechanic, selectionText?: string, {location: site, peer}: Partial<Endpoints> = {location}) {
    const moved = locationKey(site) !== locationKey(location);
    if (!replacing && !peer && !moved) {
        await commands.addMechanic(template, location);
        return;
      }
      // Selector calls onSelect before closing itself. Do not overlap dialogs.
      await Promise.resolve();
      const current = () => session === selection && target === runtime.selectedAddress && isCurrent() && sameProject() && destination();
      if (!current()) return showNotice("工厂或游戏数据已更换，请重新选择");
    const relocation = moved && site ? "安装地点将改为 " + locationLabel(site, (k, n) => runtime.localizedName(k, n)) + "。" : "";
      const name = mechanicKindLabels[template.kind];
      const summary = selectionText ? `${name}「${selectionText}」` : `${name}的空白草稿`;
      ui.confirm({
      title: replacing ? "确认替换机制" : peer ? "确认运输配置" : "确认安装地点", confirmLabel: replacing ? "确认替换" : "添加机制", expected,
        trial: template.fields?.length && runtime.catalogIndex ? {scope, template, location: site} : undefined,
        message: replacing ? "将「" + replacing.title + "」替换为" + summary + "。"
        + relocation + (replacing.entry.mechanic.peer && !peer ? "将移除运输物品和对端。" : "")
        + "原机制的设备、插件、燃料等配置将重置，保留排序、启用状态和行号。" : summary + "。" + relocation,
        action: () => {
          if (!current()) return showNotice("工厂或游戏数据已更换，操作已取消。");
        const edit = replacing ? commands.replaceMechanic(replacing.entry.id, template, moved ? site : undefined)
            : commands.addMechanic(template, site);
          void edit.catch(error => showNotice(diagnosticFrom(error).message));
        },
      });
    }
    return { commands, openSelector, ready, review, location, place };
  }

  /** All reference controls use the same picker, including the first field
   * of an unsaved row. Provider controls bind a whole tuple. */
  async function reference(source: MechanicEntry | {create: Mechanic["type"]}, field: ReferenceField, replacing?: Replacement) {
    const entry = "id" in source ? source : undefined;
    const m = entry?.mechanic;
    const {role, catalog, title, label, picker} = field;
    const value = m?.[role];
    if (m && value === undefined) return;
    const {commands, ready, openSelector, review, place, location} = beginSelection(entry?.id ?? replacing?.entry.id, replacing);
    const target = "id" in source ? source.id
      : {template: {kind: source.create}, ...(location ? {location} : {})};
    try {
      const options = picker === null ? null
        : await mechanicOptions(runtime.previewRequest(scope), target, picker);
      if (!ready()) return;
      if (options && (options.kind !== "prototype" || options.role !== role))
        return showNotice("选择条件已改变，请刷新后重试");
      if (options && !options.names.length) return showNotice("当前配置下没有可用的" + label);
      const inherited = options?.inherited_name;
      const inherit = entry && inherited ? {
        label: runtime.localizedName(catalog, inherited), active: !value,
        apply: () => review(commands.inheritPrototype(entry.id, role)),
      } : undefined;
      const changeTitle = !field.selects_work || !m?.machine?.id ? title :
        title + (m.modules?.modules.length ? " · 必要时会换机并移除超出槽位的插件" : " · 必要时会自动换机");
      openSelector(catalog, changeTitle, async (name, quality) => {
        if ("create" in source) {
          const choice = prototypeSelection(field, name, quality);
          const text = runtime.localizedName(catalog, name) || name;
          const description = field.graded ? text + " · " + (runtime.localizedName("quality", quality) || quality) : text;
          await place({kind: source.create, fields: [choice]}, description);
        } else {
          await review(commands.prototypeEdit(source.id, field, name, quality));
        }
      }, {
        ...(typeof value === "string" ? {initialName: value || undefined} : preset(value)),
        allowedNames: options?.names, inherit,
        kinds: [{kind: catalog, label}],
      });
    } catch (error) {
      if (ready()) showNotice(diagnosticFrom(error).message);
    }
  }

  function beginProcess(kind: Mechanic["type"], replacing?: Replacement, editing?: MechanicId) {
    const { commands, location, place, openSelector } = beginSelection(replacing?.entry.id, replacing);
    const name = (kind: string, id: string) => runtime.localizedName(kind, id) || id;
    function choose(option: ProcessOption, placement: ProcessPlacement) {
      const { tile, input, peer } = placement;
      const text = [option.caption, tile && name("tile", tile), input != null && input + " ℃", processLabel(option.process)].filter(Boolean).join(" · ");
      if (!option.route) {
        const preset = processPreset(kind, option, placement);
        const choice = preset.fields[0].select;
        if (editing != null && !replacing?.entry.mechanic.peer && !peer && input == null
            && locationKey(location) === locationKey(placement.location) && choice?.role === "process")
          return commands.setProcess(editing, choice.value).catch(() => {});
        const title = peer ? text + " → " + locationLabel(peer, name) : text;
        return place(preset, title, placement)
          .catch(error => showNotice(diagnosticFrom(error).message));
      }
      if (!peer) return;
      const path = routeLabel(option.route, placement.location ?? runtime.defaultLocation, peer, name);
      openSelector("item", "选择" + option.caption + "物品", (id, quality) => place(
        processPreset(kind, option, placement, {id, quality}),
        [text, path, name("item", id), name("quality", quality)].join(" · "), placement), {
        ...preset(replacing?.entry.mechanic.item), kinds: [{kind: "item", label: "物品"}],
      });
    }
    return { location, choose };
  }

  async function create(kind: Mechanic["type"], draft = false, replacing?: Replacement) {
    const [first] = selectors(kind);
    if (!first || first.role === "process") return;
    if (draft) {
      const { place } = beginSelection(replacing?.entry.id, replacing);
      await place({kind}).catch(error => showNotice(diagnosticFrom(error).message));
      return;
    }
    return reference({create: kind}, first, replacing);
  }

  async function pick(mechanic: MechanicId, role: MechanicPickKind, a?: number, b?: number) {
    const entry = getEntry(mechanic);
    if (!entry) return;
    const m = entry.mechanic;
    if (role !== "module" && role !== "beacon" && role !== "beacon-module") {
      const field = selectors(m.type).find(f => f.role === role);
      if (field && field.role !== "process") return reference(entry, field);
      return;
    }
    const { commands, openSelector, ready } = beginSelection(mechanic);
    try {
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
          const beacon = a ?? null;
          const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, { beacon: { beacon } });
          if (!ready()) return;
          if (options?.kind !== "beacon") return showNotice("当前配置无法选择插件塔，请刷新后重试");
          const { choices } = options;
          if (!choices.length) return showNotice(beacon === null
            ? "当前配置下没有可添加的插件塔"
            : "当前配置下没有可替换的插件塔");
          const current = beacon === null ? undefined : m.modules?.beacons[beacon]?.beacon;
          return openSelector("beacon", beacon === null ? "选择插件塔（添加）" : "选择插件塔", (id, quality) => {
            const value = choices.find(choice => choice.id === id && choice.quality === quality);
            if (!value) return showNotice("该插件塔与品质组合不可用，请重新选择");
            return commands.moduleMessage(mechanic, beacon === null
              ? { "add-beacon": { beacon: value } }
              : { "set-beacon": { beacon, value } });
          }, { allowedChoices: choices, ...preset(current) });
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
      if (inlet?.kind !== "fuel")
        return showNotice("当前设备没有可选的燃料入口");
      const { inlet: kind, names } = inlet;
      if (!names.length) {
        return showNotice(kind === "item"
          ? "当前目录没有符合设备要求的物品燃料"
          : "当前目录没有符合设备要求的流体燃料");
      }
      const fuel = m.fuel;
      const item = kind === "item" && fuel?.kind === "item" ? fuel.item : null;
      const fluid = kind === "fluid" && fuel?.kind === "fluid" ? fuel.fluid : undefined;
      const initial = item?.id ?? fluid;
      openSelector(kind, "选择燃料", (id, quality) => {
        const current = getEntry(mechanic)?.mechanic;
        if (current?.type !== m.type || current.machine?.id !== device.id || current.machine.quality !== device.quality) {
          return showNotice("设备或数据源已更换，请重新选择燃料");
        }
        if (kind === "item") return commands.setFuel(mechanic, {kind, item: {id, quality}});
        // Re-selecting the same fluid must keep a manual heat setting.
        if (fluid !== id) return commands.setFuel(mechanic, {kind, fluid: id});
      }, { allowedNames: names, initialName: initial && names.includes(initial) ? initial : undefined, initialQuality: item?.id ? item.quality : undefined });
    } catch (error) {
      if (ready()) showNotice(diagnosticFrom(error).message);
    }
  }

  // The choice of a silo sets a batch size. It has no quality picker.
  // Bind the buttons to the revision the physical choices were computed on.
  async function launchSilos(mechanic: MechanicId) {
    const guarded = runtime.mechanicCommands(scope, runtime.captureEdit(scope.project));
    const options = await mechanicOptions(runtime.previewRequest(scope), mechanic, "launch-silo");
    if (options?.kind !== "launch-silo") throw Error("机制类型已改变，请刷新后重试");
    return { names: options.names, choose: (silo: string) => guarded.setLaunch(mechanic, { silo }) };
  }
  async function loadPorts(entry: MechanicEntry) {
    return physicalFlows(await runtime.loadMechanicPreview(scope, entry));
  }
  const setLocation = async (id: MechanicId, location: Location | undefined, expected: EditGuard) => {
    return runtime.send(scopeMessage(scope, {'set-mechanic-location': {mechanic: id, location: location ?? null}}), expected);
  };
  return {commands, processEditor:ui.processEditor, pick, create, beginProcess, pickFuel, launchSilos, loadPorts, setLocation, cancelPending};
}
export type MechanicActions = ReturnType<typeof createMechanicActions>;
