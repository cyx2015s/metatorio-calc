import type { FactoryId } from '../runtime/bindings';
import type { ExternalInput, Location, ProjectDocument, Resource } from '../runtime/types';
import { scopeDocument } from '../runtime/project-settings.ts';
import { sourceKey } from '../flow-key.ts';
import { validDimensions } from '../resource-id.ts';
import { validLocation } from './located.ts';

export type Source = Pick<ExternalInput, 'flow' | 'location' | 'dimensions'>;

/** Only a single ambient inventory can reuse a completed read across unrelated edits. */
export function inventoryKey(project: ProjectDocument, target: FactoryId, version: number, local: boolean) {
  const table = local ? scopeDocument(project, target) : null;
  return JSON.stringify([project.id, project.context_id, target,
    table ? [table.settings, table.default_location] : version]);
}

export function sourceRows(values: Resource[]): Source[] {
  if (!Array.isArray(values)) throw Error('环境来源响应格式错误');
  return values.map(value => {
    const site = value?.location;
    if (value?.flow == null || !validDimensions(value.dimensions) || (site !== null && !validLocation(site))) {
      throw Error('环境来源与工厂地点不匹配');
    }
    return site ? {...value, location:site} : {flow:value.flow, ...(value.dimensions && {dimensions:value.dimensions})};
  });
}

/** Quotes only mask the corresponding natural supply. A zero price is
 * still a quote, and removing it re-exposes the source immediately. */
export function unpricedSources(natural: Source[], quotes: ExternalInput[], ambient?: Location) {
  if (!quotes.length || !natural.length) return natural;
  const quoted = new Set(quotes.map(row => sourceKey(row, ambient)));
  return natural.filter(row => !quoted.has(sourceKey(row)));
}
