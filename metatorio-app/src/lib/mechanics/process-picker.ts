import { normalizeSearch } from "../rich-text.ts";
import { processLabel, type ProcessIndex, type ProcessOption } from "./processes.ts";
import type { Localize } from "../display-labels";

type Filters = Record<string, string>;
type Axis = {
  id: string;
  source?: string;
  key?: string;
  label: string;
  choices: Map<string, string>;
  present: number;
};

function sourceOf(option: ProcessOption) {
  return JSON.stringify([option.process.provider, option.process.revision]);
}

// Never expose an author key as an object path. The display title is
// not an identifier, and two providers may use "quality" differently.
function attributes(option: ProcessOption) {
  const source = sourceOf(option);
  const values: Filters = {
    source, tile: JSON.stringify(option.tile), machine: option.machine.id, quality: option.machine.quality,
  };
  for (const f of option.facets ?? []) values[JSON.stringify([source, f.key])] = f.value;
  return values;
}

/** Built only for the open menu. Each row is one admitted key. At no
 * point do we combine, invent, or infer a legal tuple from its fields. */
export function processMenu(index: ProcessIndex, localize: Localize, aliases: ReadonlyMap<string, string>) {
  const groups = new Map<string, number>();
  const axes = new Map<string, Axis>();
  const titles = new Map<string, number>();
  function add(id: string, label: string, value: string, name: string, source?: string, key?: string) {
    let axis = axes.get(id);
    if (!axis) {
      axis = {id, source, key, label, choices: new Map(), present: 0};
      axes.set(id, axis);
    }
    axis.present++;
    axis.choices.set(value, name);
  }
  const rows = Array.from(index, ([key, option]) => {
    const value = attributes(option);
    const machine = localize("entity", value.machine);
    const quality = localize("quality", value.quality);
    const source = option.process.provider + " @" + option.process.revision;
    groups.set(value.source, (groups.get(value.source) ?? 0) + 1);
    add("source", "来源", value.source, source);
    add("tile", "地格", value.tile, option.tile ? localize("tile", option.tile) : "无地格");
    add("machine", "设备", value.machine, machine);
    add("quality", "品质", value.quality, quality);
    const tags: string[] = [];
    for (const f of option.facets ?? []) {
      add(JSON.stringify([value.source, f.key]), f.label, f.value, f.text, value.source, f.key);
      tags.push(f.key, f.value);
    }
    const title = [option.caption, machine, quality, source].join(" · ");
    titles.set(title, (titles.get(title) ?? 0) + 1);
    const text = normalizeSearch([title, value.machine, value.quality, option.tile, ...tags,
      option.tile && aliases.get(option.tile), processLabel(option.process)].join(" "));
    return {key, option, value, machine, quality, source, title, text};
  });
  const fields = [...axes.values()].filter(axis =>
    axis.choices.size > 1 || (axis.source && axis.present !== groups.get(axis.source)));
  const ambiguous = fields.filter(axis => axis.key && fields.some(other =>
    other !== axis && other.label === axis.label && (!other.source || other.source === axis.source)));
  for (const axis of ambiguous) axis.label += "（" + axis.key + "）";
  for (const axis of fields) {
    const names = new Map<string, number>();
    for (const text of axis.choices.values()) names.set(text, (names.get(text) ?? 0) + 1);
    for (const [id, text] of axis.choices) {
      if (names.get(text)! > 1) axis.choices.set(id, text + "（" + id + "）");
    }
  }
  function visible(filters: Filters) {
    return fields.filter(f => !f.source || groups.size === 1 || f.source === filters.source);
  }
  function initial(option?: ProcessOption) {
    if (!option) return {};
    const values = attributes(option);
    const filters: Filters = {};
    for (const field of visible(values)) if (values[field.id]) filters[field.id] = values[field.id];
    return filters;
  }
  function matching(filters: Filters, search: string) {
    const keys = Object.keys(filters).filter(key => filters[key]);
    const terms = search.trim().split(/\s+/).map(token => normalizeSearch(token)).filter(Boolean);
    return rows.filter(row => keys.every(key => row.value[key] === filters[key])
      && terms.every(token => row.text.includes(token)));
  }
  return {rows, titles, visible, initial, matching};
}
