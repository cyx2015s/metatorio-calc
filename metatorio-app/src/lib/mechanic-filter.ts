import type { DualVar, LocatedDualVar, SolarBalance } from './runtime/types';
import { MECHANIC_FLOW_BATCH_LIMIT as FLOW_PAGE_SIZE } from './runtime/bindings.ts';

export interface ExpandedFlow { location?: import("./runtime/types").Location; flow: DualVar; amount: number }
export interface FlowFilter { flow: DualVar; quality?: string; temperature?: [number, number] }

/** 稳定的流对象身份键；品质与温度作为可选细化条件。 */
export function flowObjectKey(flow: DualVar): string {
  if (typeof flow === 'string') return flow;
  const [kind, value] = Object.entries(flow)[0];
  if (kind === 'Item' || kind === 'Entity') return JSON.stringify([kind, (value as {id: string}).id]);
  if (kind === 'Fluid' || kind === 'Pollution' || kind === 'Custom') return JSON.stringify([kind, (value as {name: string}).name]);
  if (kind === 'VirtualScience') return JSON.stringify([kind, value]);
  // 抽象燃料约束保持独立身份；类别数组顺序不改变语义。
  if (kind === 'ItemFuel' || kind === 'ItemFuelSupply') {
    const fuel = value as {category: string[]; has_burnt_result?: boolean};
    return JSON.stringify([kind, [...fuel.category].sort(), !!fuel.has_burnt_result]);
  }
  return JSON.stringify(flow);
}

export function matchesFlow(flow: DualVar, filter: FlowFilter): boolean {
  if (flowObjectKey(flow) !== flowObjectKey(filter.flow)) return false;
  if (typeof flow === 'string') return true;
  const value = Object.values(flow)[0] as {quality?: string; temperature?: [number, number]};
  if (filter.quality !== undefined && value.quality !== filter.quality) return false;
  if (filter.temperature !== undefined && (!value.temperature ||
    value.temperature[0] !== filter.temperature[0] || value.temperature[1] !== filter.temperature[1])) return false;
  return true;
}

export function matchesMechanic(flows: ExpandedFlow[], input: FlowFilter | null, output: FlowFilter | null): boolean {
  return (!input || flows.some(entry => entry.amount < 0 && matchesFlow(entry.flow, input))) &&
    (!output || flows.some(entry => entry.amount > 0 && matchesFlow(entry.flow, output)));
}

/** Successful empty expansions are data; failures are retryable, not cached empties. */
export class MechanicFlowCache<T> {
  private entries = new Map<string, {
    hash: string; environment: string; pending?: number; promise: Promise<T>;
  }>();
  private capacity: number;
  constructor(capacity = Infinity) { this.capacity = capacity; }
  get(key: string, hash: string, load: () => Promise<T>,
      revision?: number, environment = ''): Promise<T> {
    const cached = this.entries.get(key);
    // Finished results are keyed by physical inputs. An outstanding request
    // checks its own document version and can fail even for unchanged inputs.
    if (cached?.hash === hash && cached.environment === environment &&
        (cached.pending == null || cached.pending === revision)) return cached.promise;
    const entry = {hash, environment, pending: revision, promise: Promise.resolve().then(load).then(flows => {
      entry.pending = undefined;
      return flows;
    }, error => {
      if (this.entries.get(key) === entry) this.entries.delete(key);
      throw error;
    })};
    if (!cached && this.entries.size >= this.capacity) this.entries.clear();
    this.entries.set(key, entry);
    return entry.promise;
  }
  clear(): void { this.entries.clear(); }
}

// Shell enforces this bound too. A filter page never needs more than one
// request, and other views can ask for individual coefficients as before.
export { FLOW_PAGE_SIZE };
type LocalBatch = typeof import('./runtime/client').mechanicFlowBatch;
type LocatedBatch = typeof import('./runtime/client').universePreviewBatch;
type RawRow<F extends LocalBatch | LocatedBatch> = NonNullable<Awaited<ReturnType<F>>[number]>;
type LoadPage<T> = (...args: Parameters<LocalBatch>) => Promise<(T | null)[]>;
type Page<T> = { rows: Parameters<LocalBatch>[3]; result: ReturnType<LoadPage<T>> };
export interface RowPreview { flows: ExpandedFlow[]; solar: SolarBalance | null }

export function localPreview(data: RawRow<LocalBatch>): RowPreview {
  return {solar: null, flows: data.map(([flow, amount]) => ({flow, amount: amount ?? NaN}))};
}

function located(flow: LocatedDualVar) {
  const location = flow?.location;
  if (flow?.flow == null || !(location?.kind === 'space' ||
      (location?.kind === 'planet' && typeof location.name === 'string'))) {
    throw Error('缺少有效的流或地点');
  }
  return flow;
}

export function locatedPreview(data: RawRow<LocatedBatch>, id: number): RowPreview {
  if (data.id !== id) throw Error('宇宙预览行与请求的机制不匹配');
  if (data.error != null) throw Error(data.error);
  return {solar: data.solar_balance, flows: data.flows.map(({flow, amount}) =>
    ({...located(flow), amount: amount ?? NaN}))};
}

export function checkedSources(sources: LocatedDualVar[]) {
  if (!Array.isArray(sources)) throw Error('宇宙来源响应格式错误');
  sources.forEach(located);
  return sources;
}

/** Collect cache misses from the current microtask by scope and version. */
export class MechanicFlowPages<T> {
  private collecting = new Map<string, Page<T>>();
  private load: LoadPage<T>;
  private decode: (data: T, id: number) => RowPreview;
  constructor(load: LoadPage<T>, decode: (data: T, id: number) => RowPreview) {
    this.load = load;
    this.decode = decode;
  }

  async get(project: number, factory: number, revision: number, index: number, id: number): Promise<RowPreview> {
    const key = JSON.stringify([project, factory, revision]);
    let page = this.collecting.get(key);
    if (!page || page.rows.length === FLOW_PAGE_SIZE) {
      const rows: Page<T>['rows'] = [];
      const previous = page?.result;
      const result = Promise.resolve().then(async () => {
        if (this.collecting.get(key)?.rows === rows) this.collecting.delete(key);
        // Summary views may ask for all rows at once. Serialize their pages
        // without letting one failed page hide successful rows in the next.
        if (previous) await previous.catch(() => {});
        const values = await this.load(project, factory, revision, rows);
        if (!Array.isArray(values) || values.length !== rows.length) throw Error('机制流响应行数不匹配');
        return values;
      });
      page = {rows, result};
      this.collecting.set(key, page);
    }
    const offset = page.rows.push([index, id]) - 1;
    const flows = (await page.result)[offset];
    if (flows == null) throw Error('机制不存在、位置已改变或配置不兼容，请刷新并检查设备');
    return this.decode(flows, id);
  }
}
