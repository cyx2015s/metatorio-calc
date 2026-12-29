import type { Selector } from "../catalog.ts";
import { PRODUCTION_FORMS } from "../runtime/bindings.ts";
import type { CatalogKind, CargoKind, EditorFacts, IdWithQuality, Mechanic, MechanicKind } from "../runtime/types";

type Template = (typeof PRODUCTION_FORMS)[number];
export type { Selector } from "../catalog.ts";
export type PrototypeField = Selector['role'];
type ActiveRole = Exclude<PrototypeField, 'process'>;

const templates = new Map<Mechanic['type'], Template>(PRODUCTION_FORMS.map(form => [form.kind, form]));
export const cargoKinds = PRODUCTION_FORMS.filter(f => f.cargo).map(f => f.kind);
export function isCargoKind(kind: Mechanic["type"]): kind is CargoKind {
  return templates.get(kind)?.cargo === true;
}

export const mechanicKindLabels: Record<string, string> =
  Object.fromEntries(PRODUCTION_FORMS.map(f => [f.kind, f.label]));

function menus() {
  const groups = new Map<string, {kind: MechanicKind; label: string; primary: Selector; allowsDraft: boolean}[]>();
  for (const form of PRODUCTION_FORMS) {
    if (form.cargo) continue;
    const items = groups.get(form.group) ?? [];
    items.push({kind: form.kind, label: form.label, primary: form.selectors[0],
      allowsDraft: form.required_selection == null});
    groups.set(form.group, items);
  }
  return Array.from(groups, ([label, items]) => ({label, items}));
}

export const mechKindGroups = menus();

export function selectors(kind: Mechanic['type']): readonly Selector[] {
  return templates.get(kind)?.selectors ?? [];
}

export function machineKind(kind: Mechanic['type']): CatalogKind {
  return selectors(kind).find(field => field.role === 'machine')?.catalog ?? 'entity';
}

export function mechanicUnit(kind: Mechanic['type']) {
  if (isCargoKind(kind)) return "件/s";
  return selectors(kind).some(s => s.role === 'machine' || s.role === 'process') ? "台" : "系数";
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
