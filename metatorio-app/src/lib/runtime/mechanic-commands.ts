import { reorderIds } from '../reorder.ts';
import { mechanicView } from '../mechanics/located.ts';
import type { AnalysisScope, LaunchChoice, ProcessKey, TemperatureEdit_Serialize as TemperatureEdit } from './bindings';
import type {
  AppMessage, DispatchResult, FactoryDocument, FactoryId, Location, MechanicAction,
  MechanicId, MechanicKind, ModuleAction, ProjectId, ScopeAction, UniverseDocument,
} from './types';

type MechanicDocument = FactoryDocument | UniverseDocument;

export interface MechanicScope { readonly project: ProjectId; readonly factory: FactoryId; readonly kind?: "universe" }

export function scopeTarget({ factory, kind }: MechanicScope): AnalysisScope {
  return kind === "universe" ? { universe: factory } : { factory };
}

export function scopeMessage(scope: MechanicScope, action: ScopeAction): AppMessage {
  return { scope: "edit", action: { project: scope.project, target: scopeTarget(scope), action } };
}

export interface FieldChange {
  readonly message: AppMessage;
  watchSource(): () => boolean;
  apply(): Promise<DispatchResult>;
}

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

  private async dispatch(message: AppMessage): Promise<DispatchResult> {
    if (!this.host.getFactory(this.scope)) throw new Error('目标工厂已不存在');
    return this.host.send(message);
  }

  private send(action: ScopeAction): Promise<DispatchResult> {
    return this.dispatch(scopeMessage(this.scope, action));
  }

  async cleanup(action: import('./types').CleanupAction): Promise<void> {
    await this.send({cleanup: action});
  }

  async cloneMechanic(mechanic: MechanicId): Promise<void> {
    await this.send({ "mechanic-list": { clone: { mechanic } } });
  }

  async addMechanic(kind: MechanicKind, initial?: MechanicAction, location?: Location): Promise<MechanicId | undefined> {
    const { project, factory } = this.scope;
    const mechanic = { kind, ...(initial ? { initial } : {}) };
    const result = await this.dispatch(this.scope.kind === "universe"
      ? { scope: "universe", action: { project, universe: factory, action: {
          "add-mechanic": { location: location ?? this.host.universeAddLocation(), mechanic },
        } } }
      : { scope: "factory", action: { project, factory, action: { "add-mechanic": mechanic } } });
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
      (mechanic, position) => this.reorderMechanic(mechanic, position),
      mechanics => this.send({ "mechanic-list": { "set-order": { mechanics } } }));
  }

  async setMechanicEnabled(mechanic: MechanicId, enabled: boolean): Promise<void> {
    await this.send({ "mechanic-list": { "set-enabled": { mechanic, enabled } } });
  }

  private commitMechanic(mechanic: MechanicId, action: MechanicAction): Promise<DispatchResult> {
    return this.send({ mechanic: { mechanic, action } });
  }

  private sourceRow(mechanic: MechanicId) {
    return this.host.getFactory(this.scope)?.mechanics.find(entry => entry.id === mechanic);
  }

  /** Only project the selected row, without rebuilding the universe's targets and flows. */
  getEntry(mechanic: MechanicId) {
    const entry = this.sourceRow(mechanic);
    return entry && mechanicView(entry);
  }

  /** The preview and eventual commit must have identical destinations and payloads. */
  private proposal(mechanic: MechanicId, action: MechanicAction): FieldChange {
    const message = scopeMessage(this.scope, { mechanic: { mechanic, action } });
    return {
      message,
      // Only a delayed review needs to read the source. Ordinary commands
      // can be sent without ever looking up the row or its current type.
      watchSource: () => {
        const source = this.sourceRow(mechanic);
        return () => !!source && source === this.sourceRow(mechanic);
      },
      apply: () => this.dispatch(message),
    };
  }

  recipeEdit(mechanic: MechanicId, id: string, quality = "normal") {
    return this.proposal(mechanic, { "set-recipe": { id, quality } });
  }

  machineEdit(mechanic: MechanicId, id: string, quality = "normal") {
    return this.proposal(mechanic, { "set-machine": { id, quality } });
  }

  resourceEdit(mechanic: MechanicId, resource: string) {
    return this.proposal(mechanic, { "set-resource": resource });
  }

  async setProcess(mechanic: MechanicId, key: ProcessKey) {
    await this.commitMechanic(mechanic, { "set-process": key });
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
  async setLaunch(mechanic: MechanicId, choice: LaunchChoice): Promise<void> {
    await this.commitMechanic(mechanic, { "set-launch": choice });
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
