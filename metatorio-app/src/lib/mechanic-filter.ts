import type { DualVar, LocatedDualVar, Location, ModuleReception, SolarBalance } from './runtime/types';
import { MECHANIC_FLOW_BATCH_LIMIT as FLOW_PAGE_SIZE, type UnitExpansion_Serialize } from './runtime/bindings.ts';
import { locationKey } from './mechanics/located.ts';

export interface ExpandedFlow { location?: Location; flow: DualVar; amount: number }
export interface FlowFilter { flow: DualVar; location?: Location; quality?: string; temperature?: [number, number] }

/** 追踪指定的流端口。手选对象仍从不限地点、品质和温度开始。 */
export function traceFilter(flow: DualVar, location?: Location): FlowFilter {
  const filter: FlowFilter = {flow, location};
  if (typeof flow !== 'string') {
    const material = flow.Item ?? flow.Entity;
    if (material?.quality) filter.quality = material.quality;
    const t = flow.Fluid?.temperature;
    if (t?.length === 2 && t.every(Number.isFinite)) filter.temperature = t;
  }
  return filter;
}

/** 稳定的流对象身份键；品质与温度作为可选细化条件。 */
export function flowObjectKey(flow: DualVar): string {
  if (typeof flow === 'string') return flow;
  const [kind, value] = Object.entries(flow)[0];
  if (kind === 'Item' || kind === 'Entity') return JSON.stringify([kind, (value as {id: string}).id]);
  if (kind === 'Fluid' || kind === 'Pollution' || kind === 'Custom') return JSON.stringify([kind, (value as {name: string}).name]);
  if (kind === 'VirtualScience') return JSON.stringify([kind, value]);
  // DualVar 的类别向量参与流身份。类别相交只决定供需之间能否转换。
  if (kind === 'ItemFuel' || kind === 'ItemFuelSupply') {
    const fuel = value as {category: string[]; has_burnt_result?: boolean};
    return JSON.stringify([kind, fuel.category, !!fuel.has_burnt_result]);
  }
  return JSON.stringify(flow);
}

export function matchesFlow(flow: DualVar, filter: FlowFilter, location?: Location): boolean {
  if (filter.location && locationKey(location) !== locationKey(filter.location)) return false;
  if (flowObjectKey(flow) !== flowObjectKey(filter.flow)) return false;
  if (typeof flow === 'string') return true;
  if (filter.quality !== undefined && (flow.Item ?? flow.Entity)?.quality !== filter.quality) return false;
  const range = flow.Fluid?.temperature;
  if (filter.temperature !== undefined && (!range ||
    range[0] !== filter.temperature[0] || range[1] !== filter.temperature[1])) return false;
  return true;
}

export function matchesMechanic(flows: ExpandedFlow[], input: FlowFilter | null, output: FlowFilter | null): boolean {
  return (!input || flows.some(entry => entry.amount < 0 && matchesFlow(entry.flow, input, entry.location))) &&
    (!output || flows.some(entry => entry.amount > 0 && matchesFlow(entry.flow, output, entry.location)));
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
type LoadPage = typeof import('./runtime/client').mechanicPreviewBatch;
type Request = Parameters<LoadPage>[0];
type Page = { rows: Parameters<LoadPage>[1]; result: ReturnType<LoadPage> };
export type ReturnedFlows = NonNullable<UnitExpansion_Serialize['returns']>;
export interface RowPreview {
  flows: ExpandedFlow[] | null;
  returns?: ReturnedFlows;
  solar: SolarBalance | null;
  reception?: ModuleReception;
}

/** A diagnosis for this exact row, distinct from a stale address or unavailable page. */
export class MechanicExpansionError extends Error {}

function located(flow: LocatedDualVar) {
  const location = flow?.location;
  if (flow?.flow == null || !(location?.kind === 'space' ||
      (location?.kind === 'planet' && typeof location.name === 'string'))) {
    throw Error('缺少有效的流或地点');
  }
  return flow;
}

/** Collect cache misses from the current microtask by scope and version. */
export class MechanicFlowPages {
  private collecting = new Map<string, Page>();
  private load: LoadPage;
  constructor(load: LoadPage) { this.load = load; }

  async get(request: Request, index: number, id: number): Promise<RowPreview> {
    const key = JSON.stringify(request);
    let page = this.collecting.get(key);
    if (!page || page.rows.length === FLOW_PAGE_SIZE) {
      const rows: Page['rows'] = [];
      const previous = page?.result;
      const result = Promise.resolve().then(async () => {
        if (this.collecting.get(key)?.rows === rows) this.collecting.delete(key);
        // Summary views may ask for all rows at once. Serialize their pages
        // without letting one failed page hide successful rows in the next.
        if (previous) await previous.catch(() => {});
        const values = await this.load(request, rows);
        if (!Array.isArray(values) || values.length !== rows.length) throw Error('机制流响应行数不匹配');
        return values;
      });
      page = {rows, result};
      this.collecting.set(key, page);
    }
    const offset = page.rows.push([index, id]) - 1;
    const row = (await page.result)[offset];
    if (row == null) throw Error('机制不存在、位置已改变或配置不兼容，请刷新并检查设备');
    if (row.id !== id) throw Error('预览行与请求的机制不匹配');
    if (row.error != null) throw new MechanicExpansionError(row.error);
    // The row exists even if the current draft did not yield a
    // production column. An empty array is a real zero-net activity.
    if (row.flows === null) return {flows:null,solar:row.solar_balance ?? null};
    const universe = 'universe' in request.scope;
    const flows = row.flows.map(([location, flow, value]) => {
      const amount = value ?? NaN;
      if (!universe) {
        if (location !== null || flow == null) throw Error('普通工厂的流或地点无效');
        return { flow, amount };
      }
      if (!location) throw Error('宇宙工厂缺少地点');
      return {...located({ location, flow }), amount};
    });
    const preview: RowPreview = {flows, solar:row.solar_balance ?? null, reception:row.reception};
    if (row.returns?.length) preview.returns = row.returns;
    return preview;
  }
}
