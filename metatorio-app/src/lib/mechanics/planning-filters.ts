import type {
  ProcessFilter_Serialize as Filter, ProcessDirectory_Serialize as Menu, ProcessSource as Source,
  ProcessCoverage_Serialize as Coverage,
} from "../runtime/bindings";
import { processFields } from "./process-picker.ts";

// Only versioned author parameters are persisted. All counts come from
// the installed menu, including combinations with no matching options.
export function planningSources(menu?: Menu) {
  return menu?.sources.map((source, i) => ({ source, axes: processFields(menu, i, true) }))
    .filter(group => group.source.filterable && group.axes.length > 0) ?? [];
}

export function inspectFilters(
  groups: ReturnType<typeof planningSources>, saved: Filter[], coverage?: (Coverage | null)[],
) {
  const byProvider = new Map(saved.map((item, i) => [item.provider, i]));
  const current = groups.map(({ source, axes }) => {
    const i = byProvider.get(source.provider);
    const result = i == null ? undefined : coverage?.[i];
    const choices = new Map(result?.selected);
    const selectors = axes.map(field => ({ ...field, selected: choices.get(field.index) }));
    return {
      source, selectors, incompatible: result === null,
      count: i == null ? source.count : result?.count,
    };
  });
  return { current, unavailable: saved.filter((_, i) => coverage?.[i] === null) };
}

// Preserve uninstalled rules until explicitly removed. Map and
// Object.fromEntries keep even "__proto__" as ordinary data.
export function editFilter(saved: Filter[], source: Source, key: string, value: string | null): Filter[] {
  const { provider, revision } = source;
  const index = saved.findIndex(rule => rule.provider === provider);
  const previous = saved[index];
  if (previous && previous.revision !== revision) throw new Error("来源版本不同，请先清除旧限制。");
  const facets = new Map(Object.entries(previous?.facets ?? {}));
  if (value == null) facets.delete(key);
  else facets.set(key, value);
  const next = saved.slice();
  if (facets.size) next[index < 0 ? next.length : index] = {provider, revision, facets: Object.fromEntries(facets)};
  else if (index >= 0) next.splice(index, 1);
  return next;
}
