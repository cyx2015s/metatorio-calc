import type {
  ProcessFilter_Serialize as Filter, ProcessMenu_Serialize as Menu, ProcessMenuSource as Source,
} from "../runtime/bindings";
import { intersectRows, menuChoices } from "./process-picker.ts";

type Axis = { key: string; label: string; choices: ReturnType<typeof menuChoices> };

// Only authors' versioned facet keys can be persisted. The global machine,
// terrain and quality axes belong to interactive search, not this policy.
export function planningSources(menu?: Menu) {
  const sources = menu?.sources.map(source => ({ source, axes: [] as Axis[] })) ?? [];
  for (const axis of menu?.axes ?? []) {
    if (axis.source != null) sources[axis.source].axes.push({
      key: axis.key, label: axis.label, choices: menuChoices(axis, id => id),
    });
  }
  return sources.filter(group => group.axes.length > 0);
}

type Groups = ReturnType<typeof planningSources>;

export function inspectFilters(groups: Groups, saved: Filter[]) {
  const remaining = new Set(saved);
  const byProvider = new Map(saved.map(item => [item.provider, item]));
  const current = groups.map(({ source, axes }) => {
    const rule = byProvider.get(source.provider);
    const keys = new Map(Object.entries(rule?.facets ?? {}));
    const matching: number[][] = [];
    const selectors = axes.map(axis => {
      const value = keys.get(axis.key);
      const selected = axis.choices.findIndex(choice => choice.id === value);
      if (selected >= 0) matching.push(axis.choices[selected].rows);
      const repeated = axes.some(other => other !== axis && other.label === axis.label);
      return { axis, selected, label: repeated ? axis.label + "（" + axis.key + "）" : axis.label };
    });
    const incompatible = rule && (rule.revision !== source.revision || matching.length !== keys.size);
    if (rule && !incompatible) remaining.delete(rule);
    let count = source.rows.length;
    if (matching.length) {
      count = 0;
      for (const _ of intersectRows(matching, source.rows)) count++;
    }
    return { source, selectors, count, incompatible };
  });
  return { current, unavailable: Array.from(remaining) };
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
