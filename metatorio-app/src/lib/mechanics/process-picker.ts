import type {
  ProcessDirectory_Serialize as Directory, ProcessValue_Serialize as Choice,
} from "../runtime/bindings";

export function menuChoices(values: readonly Choice[], label: (id: string) => string) {
  const counts = new Map<string, number>();
  // "All", "no tile" and a literal "null" are distinct browser options.
  const quote = values.some(c => !c.value);
  const rows = values.map(choice => {
    const { value, text } = choice;
    const id = quote ? JSON.stringify(value) : value!;
    const title = text ?? (value == null ? "" : label(value));
    counts.set(title, (counts.get(title) ?? 0) + 1);
    return { id, text: title, choice };
  });
  for (const c of rows) if (counts.get(c.text)! > 1) c.text += "（" + c.id + "）";
  return rows;
}

/** In the editor only axes that distinguish complete options are useful.
 * The planner can also pin a constant as a constraint on later catalogs. */
export function processFields(menu: Directory, source: number | null, policy = false) {
  const visible = menu.axes.flatMap((axis, index) => {
    if (policy) return axis.source === source ? [{axis, index}] : [];
    if (!axis.distinguishes) return [];
    if (axis.source !== null && menu.sources.length > 1 && axis.source !== source) return [];
    if (source === null || !axis.by_source) return [{axis, index}];
    const values = axis.by_source[source];
    return values ? [{axis:{...axis, values}, index}] : [];
  });
  return visible.map(({ axis, index }) => {
    const repeated = axis.source !== null && visible.some(o => o.axis !== axis && o.axis.label === axis.label);
    return { axis, index, label: repeated ? axis.label + "（" + axis.key + "）" : axis.label };
  });
}
