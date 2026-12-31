import type { Localize } from "./display-labels.ts";
import { dimensionLabel } from "./resource-id.ts";
import { locationLabel } from "./mechanics/located.ts";
import { presentFlow } from "./dual-var.ts";
import { mechanicPlace, machineKind, mechanicPrimary, mechanicUnit } from "./mechanics/presentation.ts";
import type { ProcessIndex } from "./mechanics/processes.ts";
import type {
  DualVar, Location, FactoryClusterMember, FactoryClusterZone, MechanicEntry,
} from "./runtime/types";
import { iconTypeForKind } from "./ui/icon-types.ts";

export interface ActiveClusterZone {
  key: string;
  label: string;
  mechanicIds: number[];
  isUnassigned?: boolean;
}

export interface ClusterZoneStats {
  memberCount: number;
  distinctMechanics: number;
  totalMachines: number;
  splitCount: number;
  mechanicIds: number[];
}

interface ClusterDisplay {
  label: string;
  fullLabel: string;
  quality?: string;
  iconType?: string;
  iconName?: string;
  detailKind?: string;
  flow?: DualVar;
  machineLabel?: string;
  unit?: string;
}

/** A provider caption is opaque even if it resembles a prototype or contains @. */
export function clusterRow(
  name: string, entry: MechanicEntry | undefined, localize: Localize, processes?: ProcessIndex, ambient?: Location,
): ClusterDisplay {
  if (!entry) return { label: name, fullLabel: name };
  const m = entry.mechanic;
  const primary = mechanicPrimary(m, processes);
  const where = mechanicPlace(m, entry.location ?? ambient, localize);
  const title = primary.mode ?? (primary.name ? localize(primary.prototypeKind, primary.name) : name);
  const label = where ? where + " · " + title : title;
  const quality = primary.quality && primary.quality !== "normal" ? primary.quality : undefined;
  const machine = primary.role !== "machine" && m.machine?.id;
  return {
    label,
    fullLabel: quality ? `${label}（${localize("quality", quality)}）` : label,
    quality,
    iconType: iconTypeForKind(primary.prototypeKind),
    iconName: primary.name,
    detailKind: primary.prototypeKind,
    machineLabel: machine ? localize(machineKind(m.type), machine) : undefined,
    unit: mechanicUnit(m.type),
  };
}

export function clusterZone(
  { name, anchor }: FactoryClusterZone, rows: ReadonlyMap<number, MechanicEntry>,
  localize: Localize, processes?: ProcessIndex, ambient?: Location,
): ClusterDisplay {
  if (anchor?.flow != null) {
    const {flow, location, dimensions} = anchor.flow;
    const info = presentFlow(flow, localize);
    return {
      label: info.label,
      fullLabel: [location && locationLabel(location, localize), info.description, dimensionLabel(dimensions)].filter(Boolean).join(" · "),
      quality: info.quality,
      iconType: info.type,
      iconName: info.name,
      detailKind: info.detailKind,
      flow,
    };
  }
  return clusterRow(name, anchor?.mechanic != null ? rows.get(anchor.mechanic) : undefined, localize, processes, ambient);
}

/** 汇总一个功能区（或公共边界区）的机台与拆分指标。 */
export function summarizeClusterMembers(
  members: readonly FactoryClusterMember[],
): ClusterZoneStats {
  let totalMachines = 0;
  let splitCount = 0;
  const seen = new Set<number>();
  const mechanicIds: number[] = [];

  for (const m of members) {
    if (!seen.has(m.mechanic)) {
      seen.add(m.mechanic);
      mechanicIds.push(m.mechanic);
    }
    if (m.machines != null && Number.isFinite(m.machines) && m.machines > 0) {
      totalMachines += m.machines;
    }
    if (m.share != null && Number.isFinite(m.share) && m.share < 0.9999) {
      splitCount += 1;
    }
  }

  return {
    memberCount: members.length,
    distinctMechanics: mechanicIds.length,
    totalMachines,
    splitCount,
    mechanicIds,
  };
}
