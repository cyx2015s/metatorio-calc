import type { IdWithQuality, ModuleConfig, ModuleReception } from '../runtime/types';

/** Tuple encoding is for Map/DOM identity only. Keep the actual item alongside it. */
export function variantKey(item: IdWithQuality) {
  return JSON.stringify([item.id, item.quality || 'normal']);
}

type ModuleEntry = IdWithQuality | [IdWithQuality, number];

/** A machine has individual slots, a beacon group already has counted stacks. */
export function groupModules(modules: readonly ModuleEntry[]) {
  const groups = new Map<string, { key: string; item: IdWithQuality; count: number }>();
  for (const entry of modules) {
    const [item, count] = Array.isArray(entry) ? entry : [entry, 1] as const;
    if (!item?.id || !(count > 0)) continue;
    const key = variantKey(item);
    const group = groups.get(key);
    if (group) group.count += count;
    else groups.set(key, { key, item, count });
  }
  return [...groups.values()];
}

/** A completed expansion can leave either part of a saved template inactive. */
export function installedModules(config: ModuleConfig, reception?: ModuleReception): ModuleConfig {
  if (!reception) return config;
  return {
    modules: reception.modules ? config.modules : [],
    beacons: reception.beacons ? config.beacons : [],
  };
}
