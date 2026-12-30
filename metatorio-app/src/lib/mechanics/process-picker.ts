import { normalizeSearch } from "../rich-text.ts";
import { addProcessTerms, processKey, type ProcessIndex, type ProcessOption } from "./processes.ts";
import type { Localize } from "../display-labels";
import type { ProcessMenu_Serialize as ProcessMenu } from "../runtime/bindings";

type Filters = Record<string, string>;
type Choice = { id: string; text: string; rows: number[] };
type Axis = {
  id: string;
  source?: string;
  label: string;
  choices: Choice[];
};

// Both the picker and the planner use the same sparse set intersection.
// All memberships come from the pinned catalog, in ascending row order.
export function* intersectRows(members: readonly number[][], all: Iterable<number>) {
  const lists = members.map(positions => ({ positions, cursor: 0 }));
  lists.sort((a, b) => a.positions.length - b.positions.length);
  const first = lists.shift();
  next: for (const i of first?.positions ?? all) {
    for (const list of lists) {
      while (list.positions[list.cursor] < i) list.cursor++;
      if (list.positions[list.cursor] !== i) continue next;
    }
    yield i;
  }
}

export function menuChoices(axis: ProcessMenu["axes"][number], label: (id: string) => string) {
  const counts = new Map<string, number>();
  // A null choice is a real option, distinct from "all" and the string "null".
  const nullable = axis.choices.some(c => c.value === null);
  const choices = axis.choices.map(({value, text, rows}) => {
    const id = nullable ? JSON.stringify(value) : value!;
    const title = text ?? label(value!);
    counts.set(title, (counts.get(title) ?? 0) + 1);
    return {id, text:title, rows};
  });
  for (const c of choices) if (counts.get(c.text)! > 1) c.text += "（" + c.id + "）";
  return choices;
}

/** The catalog supplies sparse memberships in the same order as its
 * options. Only the captions and search terms depend on this locale.
 * A provider's own attribute names are never used as object paths. */
export function processMenu(index: ProcessIndex, menu: ProcessMenu | undefined, localize: Localize) {
  const rows = Array.from(index, ([key, option]) => {
    const { id, quality: grade } = option.machine;
    const machine = localize("entity", id);
    const quality = localize("quality", grade);
    const source = option.process.provider + " @" + option.process.revision;
    const terms = [option.caption, machine, quality, source, id, grade];
    addProcessTerms(terms, option, localize);
    const text = normalizeSearch(terms.join(" "));
    return {key, option, machine, quality, source, text};
  });
  const fields: Axis[] = [];
  const sources = menu?.sources ?? [];
  if (sources.length > 1) {
    fields.push({
      id: "source", label: "来源",
      choices: sources.map(({provider, revision, rows}, i) =>
        ({id:String(i), text:provider + " @" + revision, rows})),
    });
  }
  const axes = menu?.axes ?? [];
  axes.forEach((axis, i) => {
    const scope = axis.source;
    const constant = (a: typeof axis) => a.source !== null && a.choices[0]?.rows.length === sources[a.source]?.rows.length;
    if (constant(axis)) return; // retained for planning preferences only
    const ambiguous = scope !== null && axes.some(other => other !== axis && !constant(other) &&
      other.label === axis.label && (other.source === null || other.source === scope));
    const choices = menuChoices(axis, value => localize(axis.catalog!, value));
    fields.push({
      id:"axis/" + i, source:scope === null ? undefined : String(scope),
      label:ambiguous ? axis.label + "（" + axis.key + "）" : axis.label, choices,
    });
  });

  function visible(filters: Filters) {
    return fields.filter(f => f.source === undefined || sources.length === 1 || f.source === filters.source);
  }
  function initial(option?: ProcessOption) {
    const filters: Filters = {};
    if (!option) return filters;
    const key = processKey(option.process);
    const position = rows.findIndex(row => row.key === key);
    if (position < 0) return filters;
    for (const field of fields) {
      const pick = field.choices.find(choice => choice.rows.includes(position));
      if (pick) filters[field.id] = pick.id;
    }
    return filters;
  }
  function matching(filters: Filters, search: string) {
    const terms = search.trim().split(/\s+/).map(token => normalizeSearch(token)).filter(Boolean);
    const tests = [];
    for (const field of visible(filters)) {
      const value = filters[field.id];
      if (!value) continue;
      const match = field.choices.find(c => c.id === value);
      if (!match) return [];
      tests.push(match.rows);
    }
    const result = [];
    for (const i of intersectRows(tests, rows.keys())) {
      const row = rows[i];
      if (terms.every(token => row.text.includes(token))) result.push(row);
    }
    return result;
  }
  return {rows, visible, initial, matching};
}
