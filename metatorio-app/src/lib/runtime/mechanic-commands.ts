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
    if (!this.host.getFactory(this.scope)) throw new Error('目标工厂已不存在');
    const { project, factory, kind } = this.scope;
    if (kind === 'universe') {
      return this.host.send({
        scope: 'universe',
        action: { project, universe: factory, action: this.universeAction(action) },
      });
    }
    return this.host.send({ scope: 'factory', action: { project, factory, action } });
  }

  /** Only list operations differ between ordinary and universe factories. */
  private universeAction(action: MechanicMutation): UniverseAction {
    if ('mechanic-list' in action) {
      const list = action['mechanic-list'];
      if ('add' in list) return { 'add-local-mechanic': { location: this.host.universeAddLocation(), kind: list.add.kind } };
      if ('clone' in list) return { 'clone-mechanic': list.clone };
      if ('remove' in list) return { 'remove-mechanic': list.remove };
      if ('reorder' in list) return { 'reorder-mechanic': list.reorder };
      return { 'set-mechanic-enabled': list['set-enabled'] };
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

  /** Only project the selected row, without rebuilding the universe's targets and flows. */
  getEntry(mechanic: MechanicId) {
    const entry = this.host.getFactory(this.scope)?.mechanics.find(entry => entry.id === mechanic);
    return entry && mechanicView(entry);
  }

  async setRecipe(mechanic: MechanicId, id: string, quality = "normal"): Promise<void> {
    await this.commitMechanic(mechanic, { "set-recipe": { id, quality } });
  }

  async setMachine(mechanic: MechanicId, id: string, quality = "normal"): Promise<void> {
    await this.commitMechanic(mechanic, { "set-machine": { id, quality } });
  }

  async setResource(mechanic: MechanicId, resource: string): Promise<void> {
    await this.commitMechanic(mechanic, { "set-resource": resource });
  }

  async setItem(mechanic: MechanicId, id: string, quality = "normal"): Promise<void> {
    await this.commitMechanic(mechanic, { "set-item": { id, quality } });
  }

  /** 由 Rust 对当前机制分派；null 恢复相应温度字段的默认行为。 */
  async setTemperature(mechanic: MechanicId, edit: TemperatureEdit): Promise<DispatchResult> {
    // JSON.stringify would silently transform NaN/Infinity into a reset.
    const [value] = Object.values(edit);
    if (value !== null && !Number.isFinite(value)) throw new Error("温度必须是有限数值");
    return this.commitMechanic(mechanic, { "set-temperature": edit });
  }

  async setFluid(mechanic: MechanicId, fluid: string): Promise<void> {
    await this.commitMechanic(mechanic, { "set-fluid": fluid });
  }

  async setTile(mechanic: MechanicId, tile: string): Promise<void> {
    await this.commitMechanic(mechanic, { "set-tile": tile });
  }

  /** null 恢复自动燃料。 */
  async setFuel(mechanic: MechanicId, fuel: import("./types").Fuel | null): Promise<void> {
    await this.commitMechanic(mechanic, { "set-fuel": fuel });
  }

  /** 反应堆相邻数；null 继承项目估计。 */
  async setNeighbours(mechanic: MechanicId, neighbours: number | null): Promise<DispatchResult> {
    if (neighbours !== null && !Number.isFinite(neighbours)) throw new Error("相邻数必须是有限数值");
    return this.commitMechanic(mechanic, { "set-neighbours": neighbours });
  }

  /** 火箭发射重量模式（true = 按重量；false = 按堆叠槽位）。 */
  async setWeightMode(mechanic: MechanicId, weightMode: boolean): Promise<void> {
    await this.commitMechanic(mechanic, { "set-weight-mode": weightMode });
  }

  async setAccumulator(mechanic: MechanicId, id: string, quality = "normal"): Promise<void> {
    await this.commitMechanic(mechanic, { "set-accumulator": { id, quality } });
  }

  moduleMessage(mechanic: MechanicId, module: ModuleAction): Promise<DispatchResult> {
    return this.commitMechanic(mechanic, { module });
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
