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

/** Keep labels out of identity. Only the installed catalog supplies roles. */
export function indexProcesses(options: readonly Option[], localize: Localize): ProcessIndex {
  const result = new Map<string, ProcessOption>();
  for (const option of options) {
    const labels = [option.title];
    for (const facet of option.facets ?? []) labels.push(facet.label + " " + facet.text);
    if (option.tile) labels.push(localize("tile", option.tile));
    const caption = labels.join(" · ");
    result.set(processKey(option.process), { ...option, caption });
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
