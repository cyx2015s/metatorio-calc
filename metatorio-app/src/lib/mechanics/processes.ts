import type { Localize } from "../display-labels";
import { compactNumber } from "../format.ts";
import { rateFactor, rateUnit } from "../target-rate.ts";
import type { IdWithQuality, TimeScale } from "../runtime/types";
import type { ProcessOption_Serialize as Option } from "../runtime/bindings";

type Key = Option["process"];
export type ProcessOption = Option & { caption: string };
/** null while loading. Only a resolved miss means the mode is unavailable. */
export type ProcessIndex = {
  lookup(key: Key): ProcessOption | undefined | null;
};

// The id may itself be JSON containing numbers outside JS's safe range.
// Treat it as one opaque string, including when comparing recommendations.
export function processKey({ provider, revision, id }: Key) {
  return JSON.stringify([provider, revision, id]);
}

export function processLabel({ provider, revision, id }: Key) {
  return provider + "/" + id + "@" + revision;
}

/** A catalog reference can illustrate a process without pretending it
 * installs that prototype as a machine. Never add this to the device list. */
export function processIcon(option?: Option | null, machine = option?.machine) {
  if (machine) return {kind: "entity", name: machine.id, quality: machine.quality};
  const facet = option?.facets?.find(f => f.catalog);
  if (facet?.catalog) return {kind: facet.catalog, name: facet.value};
  if (option?.required_technology) return {kind: "technology", name: option.required_technology};
}

export function matchesProcess(option: ProcessOption, machine?: IdWithQuality | null) {
  return option.machine?.id === machine?.id && option.machine?.quality === machine?.quality;
}

/** A cycle is an independent observation of a load. A machine can also
 * move a rated payload. Neither measurement implies a machine count. */
export function operatingRate(mode: ProcessOption | null | undefined, amount: number | null, scale: TimeScale) {
  if (amount == null || !mode) return "";
  const rate = (n: number, unit: string) => {
    const scaled = n * rateFactor(scale);
    if (!Number.isFinite(scaled)) return "—";
    const shown = compactNumber(scaled);
    return (shown === "0" && n ? scaled.toExponential(3) : shown) + " " + unit + rateUnit(scale);
  };
  const parts: string[] = [];
  if (mode.cycle_seconds) parts.push(rate(amount / mode.cycle_seconds, "次"));
  if (mode.route?.rate != null) parts.push("名义运量 " + rate(amount * mode.route.rate, "件"));
  return parts.join(" · ");
}

/** Search the same identifiers before and after committing a mode.
 * A required tile describes placement. Only the operation knows its materials. */
export function addProcessTerms(parts: string[], option: ProcessOption, localize: Localize) {
  parts.push(processLabel(option.process));
  if (option.tile) parts.push(option.tile);
  if (option.required_technology) parts.push(option.required_technology, localize("technology", option.required_technology));
  for (const { id, quality } of option.items ?? []) {
    parts.push(id, localize("item", id));
    // Both callers already index the device's own quality.
    if (quality !== option.machine?.quality) parts.push(quality, localize("quality", quality));
  }
  for (const fluid of option.fluids ?? []) parts.push(fluid, localize("fluid", fluid));
  for (const pollutant of option.pollutants ?? []) parts.push(pollutant, localize("airborne-pollutant", pollutant));
  for (const f of option.facets ?? []) parts.push(f.key, f.value);
}

/** Keep labels out of identity. Only the installed catalog supplies roles. */
export function indexProcesses(options: readonly Option[], localize: Localize) {
  const result = new Map<string, ProcessOption>();
  const counts = new Map<string, number>();
  for (const option of options) {
    const labels = [option.title];
    for (const facet of option.facets ?? []) {
      labels.push(facet.label + " " + (facet.catalog ? localize(facet.catalog,facet.value) : facet.text));
    }
    if (option.tile && !option.needs_tile) labels.push(localize("tile", option.tile));
    const caption = labels.join(" · ");
    counts.set(caption, (counts.get(caption) ?? 0) + 1);
    result.set(processKey(option.process), { ...option, caption });
  }
  // The editor, picker, recommendations and graph already show equipment
  // and grade. Don't print a pump's entire JSON key for every quality.
  const groups = new Map<string, ProcessOption[]>();
  for (const option of result.values()) {
    if (counts.get(option.caption) === 1) continue;
    const label = JSON.stringify(option.machine ? [option.caption, localize("entity", option.machine.id), localize("quality", option.machine.quality)] : [option.caption]);
    const group = groups.get(label);
    if (group) group.push(option);
    else groups.set(label, [option]);
  }
  for (const group of groups.values()) {
    if (group.length === 1) continue;
    const first = group[0].process;
    const showSource = group.some(({ process: p }) => p.provider !== first.provider || p.revision !== first.revision);
    const showId = group.some(({ process: p }) => p.id !== first.id);
    for (const option of group) {
      const { provider, revision, id } = option.process;
      // Keep the two arbitrary strings distinct even for a/b + c vs a + b/c.
      if (showSource) option.caption += " · " + (showId ? JSON.stringify(provider) : provider) + " @" + revision;
      if (showId) option.caption += " · " + id;
    }
  }
  return { entries: [...result.values()], lookup: (key: Key) => result.get(processKey(key)) };
}

export function processCaption(key: Key, machine?: IdWithQuality, index?: ProcessIndex) {
  if (!index) return processLabel(key);
  const option = index.lookup(key);
  if (option === null) return processLabel(key);
  if (!option) return "生产方式不可用 · " + processLabel(key);
  if (!matchesProcess(option, machine)) {
    return "设备或品质不匹配 · " + processLabel(key);
  }
  return option.caption;
}
