import type {
  BlueprintLayoutComparison,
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

export interface LayoutComparisonView {
  tone: "ok" | "warn" | "muted";
  headline: string;
  badge: string;
  reason: string | null;
  baselineArea: number | null;
  candidateArea: number | null;
  areaDeltaPct: number | null;
  showPipeExtent: boolean;
  baselinePipeExtent: number | null;
  candidatePipeExtent: number | null;
  pipeDelta: number | null;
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

/** 将后端返回的蓝图布局对比结构整理为清晰的展示视图。 */
export function describeLayoutComparison(
  comparison: BlueprintLayoutComparison,
): LayoutComparisonView {
  const baselineArea = comparison.baseline_area ?? null;
  const candidateArea = comparison.candidate_area ?? null;
  const areaDeltaPct =
    baselineArea != null && baselineArea > 0 && candidateArea != null
      ? ((candidateArea - baselineArea) / baselineArea) * 100
      : null;

  const baselinePipeExtent = comparison.baseline_pipe_extent ?? null;
  const candidatePipeExtent = comparison.candidate_pipe_extent ?? null;
  const showPipeExtent =
    baselinePipeExtent != null &&
    candidatePipeExtent != null &&
    (baselinePipeExtent > 0 || candidatePipeExtent > 0);
  const pipeDelta =
    showPipeExtent && baselinePipeExtent != null && candidatePipeExtent != null
      ? candidatePipeExtent - baselinePipeExtent
      : null;

  if (comparison.used_candidate) {
    return {
      tone: "ok",
      headline: "已采用聚类布局",
      badge: "更优采用",
      reason:
        areaDeltaPct != null && areaDeltaPct < 0
          ? `相较旧版主总线节省 ${Math.abs(areaDeltaPct).toFixed(1)}% 占地且通过物理校核。`
          : "聚类候选通过物理校核并优于旧版主总线。",
      baselineArea,
      candidateArea,
      areaDeltaPct,
      showPipeExtent,
      baselinePipeExtent,
      candidatePipeExtent,
      pipeDelta,
    };
  }

  if (candidateArea != null && !comparison.candidate_verified) {
    return {
      tone: "warn",
      headline: "已保留旧版布局",
      badge: "候选未通过校核",
      reason: "聚类候选未能通过物理校核，已自动回退至旧版主总线。",
      baselineArea,
      candidateArea,
      areaDeltaPct,
      showPipeExtent,
      baselinePipeExtent,
      candidatePipeExtent,
      pipeDelta,
    };
  }

  return {
    tone: "muted",
    headline: "已保留旧版布局",
    badge: "旧版更优",
    reason:
      candidateArea == null
        ? "当前工厂未能构建有效的聚类候选，已沿用旧版主总线。"
        : "聚类候选未能同时降低占地与管网跨度，已自动保留旧版主总线。",
    baselineArea,
    candidateArea,
    areaDeltaPct,
    showPipeExtent,
    baselinePipeExtent,
    candidatePipeExtent,
    pipeDelta,
  };
}
