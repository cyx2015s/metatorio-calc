import type { ProviderDescriptor } from "../runtime/game-bindings";
import type { Selector } from "../catalog.ts";
import { PRODUCTION_FORMS, type ProcessDirectory_Serialize as Directory } from "../runtime/bindings.ts";
import type { CatalogKind, EditorFacts, IdWithQuality, Mechanic } from "../runtime/types";

type Template = (typeof PRODUCTION_FORMS)[number];
export type { Selector } from "../catalog.ts";
export type PrototypeField = Selector['role'];
type ActiveRole = Exclude<PrototypeField, 'process'>;

const templates = new Map<Mechanic['type'], Template>(PRODUCTION_FORMS.map(form => [form.kind, form]));
export const mechanicKindLabels: Record<string, string> =
  Object.fromEntries(PRODUCTION_FORMS.map(f => [f.kind, f.label]));

type MenuEntry = {
  kind: Mechanic["type"];
  label: string;
  description?: string;
  /** Omitted for direct actions. Null opens the cross-source search. */
  source?: number | null;
  count?: number;
};

export function productionMenu(blank: boolean, directory: Directory | undefined,
  providers: readonly ProviderDescriptor[]) {
  const groups = new Map<string, MenuEntry[]>();
  function add(group: string, entry: MenuEntry) {
    const items = groups.get(group) ?? [];
    items.push(entry);
    groups.set(group, items);
  }
  for (const {kind, label, group, required_selection} of PRODUCTION_FORMS) {
    if (blank && required_selection != null) continue;
    if (required_selection !== "process") {
      add(group, {kind, label});
      continue;
    }
    if (!directory?.count) continue;
    directory.sources.forEach((source, index) => {
      const provider = providers.find(p => p.id === source.provider);
      if (!provider) return;
      add(provider.menu_group ?? "扩展", {
        kind, label:provider.label, description:provider.description,
        count:source.count, source:index,
      });
    });
    add(group, {kind, label, count:directory.count, source:null});
  }
  return Array.from(groups, ([label, items]) => ({label, items}));
}

export function selectors(kind: Mechanic['type']): readonly Selector[] {
  return templates.get(kind)?.selectors ?? [];
}

export function machineKind(kind: Mechanic['type']): CatalogKind {
  return selectors(kind).find(field => field.role === 'machine')?.catalog ?? 'entity';
}

export function mechanicUnit(m: Mechanic) {
  return m.machine || selectors(m.type).some(s => s.role === "machine") ? "台" : "系数";
}

export function selected(m: Mechanic, role: PrototypeField): string | IdWithQuality | undefined {
  const slot: ActiveRole = role === 'process' ? 'machine' : role;
  return m[slot];
}

/** Determine the available editors from live component presence. The
 * user can clear retained values even if the new device refuses them.
 * undefined = device lookup in flight, null = no prototype (draft).
 * No lookup or display plugin is needed for a component without equipment. */
export function controls(m: Mechanic, detail: EditorFacts | null | undefined, continuous: boolean) {
  const template = templates.get(m.type);
  const installed = detail?.controls;
  const pending = detail === undefined && !!m.machine?.id;
  const fluid = m.fluid !== undefined && (!m.machine || (installed?.fluid ?? (!pending || !!m.fluid)));
  const pickers = selectors(m.type).filter(({role}) =>
    m[role] !== undefined && (role !== 'fluid' || fluid)
  );
  // Resolve display only. Inheritance stays blank in the editable row.
  const workingFluid = fluid ? m.fluid || installed?.fixed_fluid : undefined;
  const inheritsFluid = !!workingFluid && !m.fluid;
  const fuel = m.fuel;
  const input = m.input !== undefined && (installed?.input ?? (!pending || !!m.fluid));
  const output = m.output !== undefined && (installed?.output ?? !pending);
  const heat = m.heat === undefined || pending ? null : installed ? installed.heat : 15;
  const acceptsFuel = m.fuel !== undefined && !!m.machine?.id && !!installed?.fuel;
  const fuelTemperature = fuel?.kind === 'fluid' &&
    (detail === null ? !!template?.allows_fluid_fuel
      : installed?.fuel === 'fluid' && (!detail?.fuel_fluid_filter || detail.fuel_fluid_filter === fuel.fluid));
  const neighbours = m.neighbours !== undefined;
  // A move into orbit changes storage demand, not the editable reference.
  // A retained accumulator still counts towards the quality ceiling.
  const accumulator = m.accumulator === undefined ? null : continuous ? 'unused' : 'storage';
  const launch = m.launch !== undefined;
  return {
    pickers, pending, input, output, heat, acceptsFuel, fuelTemperature,
    working: installed?.working, workingError: installed?.working_error,
    convertedFuel: installed?.converted_fuel === true,
    fluid, workingFluid, inheritsFluid, neighbours, defaultNeighbours: template?.default_neighbours, accumulator, launch,
    modules: m.modules !== undefined,
    settings: !!fuel || acceptsFuel || input || output || heat !== null || neighbours || !!accumulator || launch,
  };
}
