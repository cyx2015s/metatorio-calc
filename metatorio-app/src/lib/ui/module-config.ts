import type { IdWithQuality, ModuleConfigInput } from "$lib/runtime/bindings";

// One compact row of controls per page. A page is just a viewport: it
// never limits a configured capacity or hides out-of-range saved slots.
const PAGE_SIZE = 8;

export function modulePage(installed: number, capacity: number | null, requested: number) {
  const total = Math.max(installed, capacity ?? 0);
  const pages = Math.max(1, Math.ceil(total / PAGE_SIZE));
  const page = Math.max(1, Math.min(pages, requested));
  const start = (page - 1) * PAGE_SIZE;
  const slots = Array.from({ length: Math.min(PAGE_SIZE, total - start) }, (_, i) => start + i);
  return { page, pages, slots };
}

// SetModuleSlot fills the gap up to the selected index in one World edit.
export function fillLastSlot(modules: IdWithQuality[], capacity: number | null) {
  const module = modules.at(-1);
  if (!module || capacity == null || modules.length >= capacity) return null;
  return { slot: capacity - 1, module };
}

// This is a proposed alternative to the original clipboard. Never send an
// adjusted value without confirmation, or turn a paste into a Clear action.
export function pasteAdjustment(source: ModuleConfigInput | null, capacity: number | null, skipTowers: boolean) {
  if (!source || capacity == null) return null;
  const discarded = Math.max(0, source.modules.length - capacity);
  const skipped = skipTowers ? source.beacons.length : 0;
  if (!discarded && !skipped) return null;
  const modules = discarded ? source.modules.slice(0, capacity) : source.modules;
  const beacons = skipTowers ? [] : source.beacons;
  if (!modules.length && !beacons.length) return null;
  return { config: { modules, beacons }, discarded, skipped };
}
