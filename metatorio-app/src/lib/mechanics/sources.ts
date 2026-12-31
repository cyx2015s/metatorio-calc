import type { AnalysisScope } from '../runtime/bindings';
import type { ExternalInput, ProjectDocument, Resource } from '../runtime/types';
import { scopeDocument } from '../runtime/project-settings.ts';
import { sourceKey } from '../flow-key.ts';
import { validLocation } from './located.ts';

export type Source = Pick<ExternalInput, 'flow' | 'location'>;

/** Local supplies depend only on the ambient site. The World owns the
 * universe's site set, including disabled rows and budget-only locations. */
export function inventoryKey(project: ProjectDocument, target: AnalysisScope, version: string) {
  const site = target.universe == null ? scopeDocument(project, target)?.settings : undefined;
  return JSON.stringify([project.id, project.context_id, target,
    target.universe == null ? [site?.planet, site?.surface] : version]);
}

export function sourceRows(values: Resource[], target: AnalysisScope): Source[] {
  if (!Array.isArray(values)) throw Error('环境来源响应格式错误');
  return values.map(value => {
    const site = value?.location;
    if (value?.flow == null || (target.universe == null ? site !== null : !validLocation(site))) {
      throw Error('环境来源与工厂地点不匹配');
    }
    return site ? {flow:value.flow, location:site} : {flow:value.flow};
  });
}

/** Quotes only mask the corresponding natural supply. A zero price is
 * still a quote, and removing it re-exposes the source immediately. */
export function unpricedSources(natural: Source[], quotes: ExternalInput[]) {
  if (!quotes.length || !natural.length) return natural;
  const quoted = new Set(quotes.map(({flow, location}) => sourceKey(flow, location)));
  return natural.filter(({flow, location}) => !quoted.has(sourceKey(flow, location)));
}
