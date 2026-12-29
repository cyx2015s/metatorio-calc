import type { Localize } from "../display-labels";
import type { CatalogIndex, IdWithQuality } from "../runtime/types";

type Option = NonNullable<CatalogIndex["processes"]>[number];
type Key = Option["process"];
export type ProcessOption = Option & { caption: string };
export type ProcessIndex = ReadonlyMap<string, ProcessOption>;

// The id may itself be JSON containing numbers outside JS's safe range.
// Treat it as one opaque string, including when comparing recommendations.
export function processKey({ provider, revision, id }: Key) {
  return JSON.stringify([provider, revision, id]);
}

export function processLabel({ provider, revision, id }: Key) {
  return provider + "/" + id + "@" + revision;
}

export function matchesProcess(option: ProcessOption, machine?: IdWithQuality) {
  return option.machine.id === machine?.id && option.machine.quality === machine.quality;
}

/** Search the same identifiers before and after committing a mode.
 * A required tile describes placement. Only the operation knows its materials. */
export function addProcessTerms(parts: string[], option: ProcessOption, localize: Localize) {
  parts.push(processLabel(option.process));
  if (option.tile) parts.push(option.tile);
  for (const item of option.items ?? []) parts.push(item, localize("item", item));
  for (const fluid of option.fluids ?? []) parts.push(fluid, localize("fluid", fluid));
  for (const f of option.facets ?? []) parts.push(f.key, f.value);
}

/** Keep labels out of identity. Only the installed catalog supplies roles. */
export function indexProcesses(options: readonly Option[], localize: Localize): ProcessIndex {
  const result = new Map<string, ProcessOption>();
  for (const option of options) {
    const labels = [option.title];
    for (const facet of option.facets ?? []) labels.push(facet.label + " " + facet.text);
    if (option.tile) labels.push(localize("tile", option.tile));
    result.set(processKey(option.process), { ...option, caption: labels.join(" · ") });
  }
  return result;
}

export function processCaption(key: Key, machine?: IdWithQuality, index?: ProcessIndex) {
  if (!index) return processLabel(key);
  const option = index.get(processKey(key));
  if (!option) return "生产方式不可用 · " + processLabel(key);
  if (!matchesProcess(option, machine)) {
    return "设备或品质不匹配 · " + processLabel(key);
  }
  return option.caption;
}
