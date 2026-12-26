import { reorderIds } from '../reorder.ts';
import { mechanicView } from '../mechanics/located.ts';
import type { TemperatureEdit_Serialize as TemperatureEdit } from './bindings';
import type {
  AppMessage, DispatchResult, FactoryAction, FactoryDocument, FactoryId, Location, MechanicAction,
  MechanicId, MechanicKind, ModuleAction, ProjectId, UniverseAction, UniverseDocument,
} from './types';

type MechanicMutation = Extract<FactoryAction,
  { mechanic: unknown } | { 'mechanic-list': unknown } | { cleanup: unknown }>;

type MechanicDocument = FactoryDocument | UniverseDocument;

function findEntry(document: MechanicDocument | null, id: MechanicId) {
  const entry = document?.mechanics.find(entry => entry.id === id);
  return entry && mechanicView(entry);
}

export interface MechanicScope { readonly project: ProjectId; readonly factory: FactoryId; readonly kind?: "universe" }
export interface MechanicCommandHost {
  send(message: AppMessage): Promise<DispatchResult>;
  getFactory(scope: MechanicScope): MechanicDocument | null;
  universeAddLocation(): Location;
}

/** All mechanism writes bind their destination once, independently of UI selection. */
export class MechanicCommands {
  readonly scope: MechanicScope;
  private readonly host: MechanicCommandHost;
  constructor(host: MechanicCommandHost, scope: MechanicScope) {
    this.host = host;
    this.scope = Object.freeze({...scope});
  }

  private async send(action: MechanicMutation): Promise<DispatchResult> {
    const document = this.host.getFactory(this.scope);
    if (!document) throw new Error('目标工厂已不存在');
    const { project, factory, kind } = this.scope;
    if (kind === 'universe') {
      return this.host.send({
        scope: 'universe',
        action: { project, universe: factory, action: this.universeAction(action, document) },
      });
    }
    return this.host.send({ scope: 'factory', action: { project, factory, action } });
  }

  /** Local edits are identical in both scopes. Only transport and list operations differ. */
  private universeAction(action: MechanicMutation, document: MechanicDocument): UniverseAction {
    if ('mechanic-list' in action) {
      const list = action['mechanic-list'];
      if ('add' in list) return { 'add-local-mechanic': { location: this.host.universeAddLocation(), kind: list.add.kind } };
      if ('clone' in list) return { 'clone-mechanic': list.clone };
      if ('remove' in list) return { 'remove-mechanic': list.remove };
      if ('reorder' in list) return { 'reorder-mechanic': list.reorder };
      return { 'set-mechanic-enabled': list['set-enabled'] };
    }
    if ('mechanic' in action) {
      const {mechanic, action: edit} = action.mechanic;
      if ('item-launch' in edit && 'set-item' in edit['item-launch'] &&
          findEntry(document, mechanic)?.transport) {
        return { 'set-transport-item': { mechanic, item: edit['item-launch']['set-item'].item } };
      }
    }
    return action;
  }

  async cleanup(action: import('./types').CleanupAction): Promise<void> {
    await this.send({cleanup: action});
  }

  async cloneMechanic(mechanic: MechanicId): Promise<void> {
    await this.send({ "mechanic-list": { clone: { mechanic } } });
  }

  async addMechanic(kind: MechanicKind): Promise<MechanicId | undefined> {
    const result = await this.send({ "mechanic-list": { add: { kind } } });
    return result.created.mechanics[0];
  }

  async removeMechanic(mechanic: MechanicId): Promise<void> {
    await this.send({ "mechanic-list": { remove: { mechanic } } });
  }

  /** 机制排序（position 为目标位置）。 */
  async reorderMechanic(mechanic: MechanicId, position: number): Promise<void> {
    await this.send({ "mechanic-list": { reorder: { mechanic, position } } });
  }

  reorderMechanics(order: MechanicId[]): Promise<void> {
    return reorderIds(order, () => this.host.getFactory(this.scope)?.mechanics ?? [],
      (mechanic, position) => this.reorderMechanic(mechanic, position));
  }

  async setMechanicEnabled(mechanic: MechanicId, enabled: boolean): Promise<void> {
    await this.send({ "mechanic-list": { "set-enabled": { mechanic, enabled } } });
  }

  private commitMechanic(mechanic: MechanicId, action: MechanicAction): Promise<DispatchResult> {
    return this.send({ mechanic: { mechanic, action } });
  }

  async mechanicMessage(mechanic: MechanicId, action: MechanicAction): Promise<void> {
    await this.commitMechanic(mechanic, action);
  }

  /** Only project the selected row, without rebuilding the universe's targets and flows. */
  getEntry(mechanic: MechanicId) {
    return findEntry(this.host.getFactory(this.scope), mechanic);
  }

  /** 当前机制的类型（来自文档快照）；用于构造按类型标签的 action。 */
  mechanicKind(mechanic: MechanicId): import("./types").MechanicKind {
    const kind = this.getEntry(mechanic)?.mechanic.type;
    if (!kind) throw new Error(`机制 #${mechanic} 不存在`);
    return kind;
  }

  async setRecipe(mechanic: MechanicId, recipe: string, quality = "normal"): Promise<void> {
    const recipeId = { id: recipe, quality } as import("./types").IdWithQuality;
    await this.mechanicMessage(mechanic, { recipe: { "set-recipe": { recipe: recipeId } } });
  }

  async setMachine(mechanic: MechanicId, machine: string, quality = "normal"): Promise<void> {
    const machineId = { id: machine, quality } as import("./types").IdWithQuality;
    switch (this.mechanicKind(mechanic)) {
      case "recipe":
        return this.mechanicMessage(mechanic, { recipe: { "set-machine": { machine: machineId } } });
      case "mining":
        return this.mechanicMessage(mechanic, { mining: { "set-machine": { machine: machineId } } });
      case "tile-extract":
        return this.setTileExtractMachine(mechanic, machine, quality);
      default:
        throw new Error(`${this.mechanicKind(mechanic)} 机制不支持设置机器`);
    }
  }

  async setResource(mechanic: MechanicId, resource: string): Promise<void> {
    await this.mechanicMessage(mechanic, { mining: { "set-resource": { resource } } });
  }

  async setItem(mechanic: MechanicId, item: string, quality = "normal"): Promise<void> {
    const itemId = { id: item, quality } as import("./types").IdWithQuality;
    switch (this.mechanicKind(mechanic)) {
      case "spoil":
        return this.mechanicMessage(mechanic, { spoil: { "set-item": { item: itemId } } });
      case "item-fuel":
        return this.mechanicMessage(mechanic, { "item-fuel": { "set-item": { item: itemId } } });
      case "virtual-science":
        return this.mechanicMessage(mechanic, { "virtual-science": { "set-item": { item: itemId } } });
      case "tile-dispose":
        return this.setTileDisposeItem(mechanic, item, quality);
      case "item-launch":
        return this.mechanicMessage(mechanic, { "item-launch": { "set-item": { item: itemId } } });
      case "plant":
        return this.mechanicMessage(mechanic, { plant: { "set-seed": { seed: itemId } } });
      default:
        throw new Error(`${this.mechanicKind(mechanic)} 机制不支持设置物品`);
    }
  }

  async setGenerator(mechanic: MechanicId, generator: string, quality = "normal"): Promise<void> {
    const action={"set-generator":{generator:{id:generator,quality}}};
    await this.mechanicMessage(mechanic,this.mechanicKind(mechanic)==="fusion-generator"?{"fusion-generator":action}:{generator:action});
  }

  async setBoiler(mechanic: MechanicId, boiler: string, quality = "normal"): Promise<void> {
    await this.mechanicMessage(mechanic, {
      boiler: { "set-boiler": { boiler: { id: boiler, quality } } },
    });
  }

  /** 由 Rust 对当前机制分派；null 恢复相应温度字段的默认行为。 */
  async setTemperature(mechanic: MechanicId, edit: TemperatureEdit): Promise<DispatchResult> {
    // JSON.stringify would silently transform NaN/Infinity into a reset.
    const [value] = Object.values(edit);
    if (value !== null && !Number.isFinite(value)) throw new Error("温度必须是有限数值");
    return this.commitMechanic(mechanic, { "set-temperature": edit });
  }

  /** 流体燃料机制：选择热值流体。 */
  async setFluidFuel(mechanic: MechanicId, fluid: string): Promise<void> {
    await this.mechanicMessage(mechanic, { "fluid-fuel": { "set-fluid": { fluid } } });
  }

  /** 流体热机制：选择提热流体。 */
  async setFluidHeat(mechanic: MechanicId, fluid: string): Promise<void> {
    await this.mechanicMessage(mechanic, { "fluid-heat": { "set-fluid": { fluid } } });
  }

  /** 地格抽取：选择地格（**地格决定产出哪种流体**）。 */
  async setTileExtractTile(mechanic: MechanicId, tile: string): Promise<void> {
    await this.mechanicMessage(mechanic, { "tile-extract": { "set-tile": { tile } } });
  }

  /** 地格抽取：选择抽取机械（决定速率 pumping_speed）。 */
  async setTileExtractMachine(
    mechanic: MechanicId,
    machine: string,
    quality = "normal",
  ): Promise<void> {
    await this.mechanicMessage(mechanic, {
      "tile-extract": { "set-machine": { machine: { id: machine, quality } } },
    });
  }

  /** 地格销毁：选择可销毁物品的地格（后端要求 destroys_dropped_items）。 */
  async setTileDisposeTile(mechanic: MechanicId, tile: string): Promise<void> {
    await this.mechanicMessage(mechanic, { "tile-dispose": { "set-tile": { tile } } });
  }

  /** 地格销毁：选择被销毁的物品。 */
  async setTileDisposeItem(
    mechanic: MechanicId,
    item: string,
    quality = "normal",
  ): Promise<void> {
    await this.mechanicMessage(mechanic, {
      "tile-dispose": { "set-item": { item: { id: item, quality } } },
    });
  }

  /** 指定机制燃料（配方/采矿/锅炉/反应堆）；null = 自动（燃料类别抽象）。 */
  async setFuel(mechanic: MechanicId, fuel: import("./types").Fuel | null): Promise<void> {
    const kind = this.mechanicKind(mechanic);
    if (kind === "recipe") {
      return this.mechanicMessage(mechanic, { recipe: { "set-fuel": { fuel } } });
    }
    if (kind === "mining") {
      return this.mechanicMessage(mechanic, { mining: { "set-fuel": { fuel } } });
    }
    if (kind === "boiler") {
      return this.mechanicMessage(mechanic, { boiler: { "set-fuel": { fuel } } });
    }
    if (kind === "reactor" || kind === "fusion-reactor") {
      const action={"set-fuel":{fuel}};
      return this.mechanicMessage(mechanic,kind==="fusion-reactor"?{"fusion-reactor":action}:{reactor:action});
    }
    throw new Error(`${kind} 机制不支持指定燃料`);
  }

  /** 反应堆相邻数；null 继承项目估计。 */
  async setNeighbours(mechanic: MechanicId, neighbours: number | null): Promise<DispatchResult> {
    const action={"set-neighbours":{neighbours}};
    return this.commitMechanic(mechanic,this.mechanicKind(mechanic)==="fusion-reactor"?{"fusion-reactor":action}:{reactor:action});
  }

  /** 火箭发射重量模式（true = 按重量；false = 按堆叠槽位）。 */
  async setWeightMode(mechanic: MechanicId, weight_mode: boolean): Promise<void> {
    await this.mechanicMessage(mechanic, { "item-launch": { "set-weight-mode": { weight_mode } } });
  }

  async setReactor(mechanic: MechanicId, reactor: string, quality = "normal"): Promise<void> {
    const action={"set-reactor":{reactor:{id:reactor,quality}}};
    await this.mechanicMessage(mechanic,this.mechanicKind(mechanic)==="fusion-reactor"?{"fusion-reactor":action}:{reactor:action});
  }

  async setSolarPanel(mechanic: MechanicId, solarPanel: string, quality = "normal"): Promise<void> {
    await this.mechanicMessage(mechanic, {
      solar: { "set-solar-panel": { solar_panel: { id: solarPanel, quality } } },
    });
  }

  async setAccumulator(mechanic: MechanicId, accumulator: string, quality = "normal"): Promise<void> {
    await this.mechanicMessage(mechanic, {
      solar: { "set-accumulator": { accumulator: { id: accumulator, quality } } },
    });
  }

  async setFluid(mechanic: MechanicId, fluid: string): Promise<void> {
    switch (this.mechanicKind(mechanic)) {
      case "generator":
        return this.mechanicMessage(mechanic, { generator: { "set-fluid": { fluid } } });
      case "boiler":
        return this.mechanicMessage(mechanic, { boiler: { "set-fluid": { fluid } } });
      default:
        throw new Error(`${this.mechanicKind(mechanic)} 机制不支持设置流体`);
    }
  }

  /** 模块配置消息（按机制类型包装 recipe/mining）。 */
  async moduleMessage(mechanic: MechanicId, module: ModuleAction): Promise<DispatchResult> {
    const kind = this.mechanicKind(mechanic);
    if (kind !== "recipe" && kind !== "mining") throw new Error(`${kind} 机制不支持模块配置`);
    const action = kind === "recipe" ? { recipe: { module } } : { mining: { module } };
    return this.commitMechanic(mechanic, action);
  }

  async setModuleSlot(
    mechanic: MechanicId,
    slot: number,
    module: string | null,
    quality = "normal",
  ): Promise<void> {
    const moduleId = module ? { id: module, quality } : null;
    await this.moduleMessage(mechanic, {
      "set-module-slot": { slot, module: moduleId },
    });
  }

  async clearModules(mechanic: MechanicId): Promise<void> {
    await this.moduleMessage(mechanic, "clear-modules");
  }

}
