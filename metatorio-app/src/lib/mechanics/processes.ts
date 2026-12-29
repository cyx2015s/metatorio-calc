import type { Localize } from "../display-labels";
import type { CatalogIndex, IdWithQuality } from "../runtime/types";

type Option = NonNullable<CatalogIndex["processes"]>[number];
type Key = Option["process"];
export type ProcessOption = Option & { caption: string; fluidAlias?: string };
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

/** Search the same non-display identifiers before and after committing a mode.
 * Two values may deliberately have the same localized text. */
export function addProcessTerms(parts: string[], option: ProcessOption) {
  parts.push(processLabel(option.process));
  if (option.tile) parts.push(option.tile);
  if (option.fluidAlias) parts.push(option.fluidAlias);
  for (const f of option.facets ?? []) parts.push(f.key, f.value);
}

/** Keep labels out of identity. Only the installed catalog supplies roles. */
export function indexProcesses(options: readonly Option[], localize: Localize, entries?: CatalogIndex["entries"]): ProcessIndex {
  const result = new Map<string, ProcessOption>();
  // One shared alias per referenced tile, never a full catalog scan per menu.
  const aliases = new Map<string, string>();
  if (entries && options.some(o => o.tile)) {
    const pending = new Set<string>();
    for (const option of options) if (option.tile) pending.add(option.tile);
    for (const { kind, name, tile } of entries) {
      if (kind !== "tile" || !pending.delete(name)) continue;
      if (tile?.fluid) aliases.set(name, tile.fluid + " " + localize("fluid", tile.fluid));
      if (!pending.size) break;
    }
  }
  for (const option of options) {
    const labels = [option.title];
    for (const facet of option.facets ?? []) labels.push(facet.label + " " + facet.text);
    if (option.tile) labels.push(localize("tile", option.tile));
    const caption = labels.join(" · ");
    const mode: ProcessOption = { ...option, caption };
    if (option.tile) mode.fluidAlias = aliases.get(option.tile);
    result.set(processKey(option.process), mode);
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
