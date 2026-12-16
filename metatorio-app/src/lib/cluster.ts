import type {
  CatalogKind,
  FactoryClusterMember,
  MechanicEntry,
} from "./runtime/types";

export interface ActiveClusterZone {
  key: string;
  label: string;
  mechanicIds: number[];
  isUnassigned?: boolean;
}

export interface ClusterKeyInfo {
  label: string;
  quality: string | null;
  iconType: string;
  iconName: string;
  detailKind?: CatalogKind;
  prefixTag?: string;
}

export interface ClusterZoneStats {
  memberCount: number;
  distinctMechanics: number;
  totalMachines: number;
  splitCount: number;
  mechanicIds: number[];
}

/**
 * 解析聚类报告中的分区键或成员键（如 `target:iron-plate@rare`、`mine:iron-ore`、
 * `extract:water`、`plant:yumako-seed`、`spoil:nutrients`、`launch:space-science-pack`
 * 或普通配方 `electronic-circuit@uncommon`），返回本地化标签与图标信息。
 */
export function parseClusterKey(
  rawKey: string,
  localize: (kind: string, name: string) => string,
): ClusterKeyInfo {
  const splitQuality = (input: string): [string, string | null] => {
    const at = input.indexOf("@");
    if (at === -1) return [input, null];
    const q = input.slice(at + 1);
    return [input.slice(0, at), q && q !== "normal" ? q : null];
  };

  if (rawKey.startsWith("target:")) {
    const [name, quality] = splitQuality(rawKey.slice("target:".length));
    const itemLabel = localize("item", name);
    if (itemLabel !== name) {
      return {
        label: itemLabel,
        quality,
        iconType: "item",
        iconName: name,
        detailKind: "item",
      };
    }
    const fluidLabel = localize("fluid", name);
    if (fluidLabel !== name) {
      return {
        label: fluidLabel,
        quality,
        iconType: "fluid",
        iconName: name,
        detailKind: "fluid",
      };
    }
    return {
      label: name,
      quality,
      iconType: "item",
      iconName: name,
      detailKind: "item",
    };
  }

  if (rawKey.startsWith("mine:")) {
    const name = rawKey.slice("mine:".length);
    return {
      label: localize("resource", name),
      quality: null,
      iconType: "entity",
      iconName: name,
      detailKind: "resource",
      prefixTag: "采矿",
    };
  }

  if (rawKey.startsWith("extract:")) {
    const name = rawKey.slice("extract:".length);
    return {
      label: localize("tile", name),
      quality: null,
      iconType: "tile",
      iconName: name,
      detailKind: "tile",
      prefixTag: "抽取",
    };
  }

  if (rawKey.startsWith("plant:")) {
    const name = rawKey.slice("plant:".length);
    return {
      label: localize("item", name),
      quality: null,
      iconType: "item",
      iconName: name,
      detailKind: "item",
      prefixTag: "种植",
    };
  }

  if (rawKey.startsWith("spoil:")) {
    const name = rawKey.slice("spoil:".length);
    return {
      label: localize("item", name),
      quality: null,
      iconType: "item",
      iconName: name,
      detailKind: "item",
      prefixTag: "变质",
    };
  }

  if (rawKey.startsWith("launch:")) {
    const name = rawKey.slice("launch:".length);
    return {
      label: localize("item", name),
      quality: null,
      iconType: "item",
      iconName: name,
      detailKind: "item",
      prefixTag: "发射",
    };
  }

  const [name, quality] = splitQuality(rawKey);
  return {
    label: localize("recipe", name),
    quality,
    iconType: "recipe",
    iconName: name,
    detailKind: "recipe",
  };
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

/** 判断成员机制的量纲单位。 */
export function clusterMemberUnit(entry: MechanicEntry | undefined): string {
  if (!entry) return "台";
  if (entry.transport) return "件/s";
  const kind = entry.mechanic.type;
  if (
    kind === "recipe" ||
    kind === "mining" ||
    kind === "tile-extract" ||
    kind === "generator" ||
    kind === "fusion-generator" ||
    kind === "boiler" ||
    kind === "reactor" ||
    kind === "fusion-reactor" ||
    kind === "solar"
  ) {
    return "台";
  }
  return "系数";
}
