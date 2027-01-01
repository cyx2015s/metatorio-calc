import type { IdWithQuality, Location, Mechanic, MechanicEntry, Suggestion } from "../runtime/types";
import { locationKey, locationLabel } from "./located.ts";
import { processCaption, processKey, type ProcessIndex } from "./processes.ts";

import { endpoints, installationSite, missingHost, routeLabel, type Endpoints, type linkedStation } from "./item-route.ts";
import { selectors, selected } from "./editor.ts";
export { machineKind, mechanicKindLabels, mechanicUnit } from "./editor.ts";

/** One primary identity for editor selection, icons, quality and group headings. */
export function mechanicPrimary(mechanic: Mechanic, processes?: ProcessIndex) {
  const form = selectors(mechanic.type);
  const field = mechanic.process && mechanic.item ? form.find(s => s.role === "item") : form[0];
  const kind = field?.catalog ?? "entity";
  const value = field && selected(mechanic, field.role);
  return {
    role: field?.role, kind, prototypeKind: field?.role === "machine" ? "entity" : kind,
    ...(mechanic.process ? {mode: processCaption(mechanic.process, mechanic.machine, processes), tile: mechanic.tile} : {}),
    name: typeof value === "string" ? value : value?.id ?? "",
    quality: typeof value === "object" ? value.quality : "normal",
  };
}

export function mechanicTitle(ref: ReturnType<typeof mechanicPrimary>, localize: Localize) {
  if (ref.mode && ref.role !== "item") return ref.tile ? ref.mode + " · " + localize("tile", ref.tile) : ref.mode;
  const label = ref.name && localize(ref.prototypeKind, ref.name);
  return ref.mode ? [ref.mode, label].filter(Boolean).join(" · ") : label;
}

export function mechanicPlace(mechanic: Mechanic, site: Location | null | undefined,
  localize: Localize, processes?: ProcessIndex) {
  if (mechanic.peer && mechanic.process)
    return routeLabel(processes?.lookup(mechanic.process)?.route, site ?? undefined, mechanic.peer, localize);
  return site ? locationLabel(site, localize) : "";
}

type Slot = Exclude<keyof Mechanic, "type">;
type Value = Mechanic[Slot];
type ModuleEdit = NonNullable<Suggestion['preset']['fields'][number]['module']>;
type Localize = (kind: string, id: string) => string;

const pair = ({id, quality}: IdWithQuality) => [id, quality];

function identity(value: Value) {
  if (value && typeof value === "object") {
    if ("provider" in value) return processKey(value);
    if ("quality" in value) return pair(value);
    if ("kind" in value) {
      if (value.kind === "item") return [value.kind, pair(value.item)];
      if (value.kind === "fluid") return [value.kind, value.fluid, value.temperature];
      return locationKey(value);
    }
    if ("modules" in value) return [value.modules.map(pair), value.beacons.map(b =>
      [pair(b.beacon), b.count, b.share, b.modules.map(([item, count]) => [pair(item), count])])];
  }
  return value;
}

function describeModules(op: ModuleEdit, graded: (kind: string, value: IdWithQuality) => string) {
  const module = (value: IdWithQuality) => graded("module", value);
  const tower = (value: IdWithQuality) => graded("beacon", value);
  if (op === "clear-modules") return "清空机器插件和插件塔";
  if (op["replace-config"]) {
    const config = op["replace-config"].config;
    // Only combine adjacent equal slots. Their order and every tower's
    // individual loadout matter, even for identical tower prototypes.
    const slots: string[] = [];
    for (let i = 0; i < config.modules.length;) {
      const first = config.modules[i];
      let j = i + 1;
      while (j < config.modules.length && config.modules[j].id === first.id && config.modules[j].quality === first.quality) j++;
      slots.push(module(first) + (j > i + 1 ? " ×" + (j - i) : ""));
      i = j;
    }
    const towers = config.beacons.map((b, i) => {
      const stacks = b.modules.map(([m, n]) => module(m) + " ×" + n);
      return `第 ${i+1} 组 ${tower(b.beacon)} ×${b.count}，共享 ${b.share}，塔内 ${stacks.join("、") || "空"}`;
    });
    return `整套替换 · 机器插件 ${slots.join("、") || "空"} · 插件塔 ${towers.join(" / ") || "无"}`;
  }
  const slot = op["set-module-slot"];
  if (slot) return slot.module ? `机器第 ${slot.slot+1} 槽装入 ${module(slot.module)}（补齐空槽）` : `移除机器第 ${slot.slot+1} 槽`;
  const add = op["add-beacon"];
  if (add) return "添加插件塔 " + tower(add.beacon);
  const remove = op["remove-beacon"];
  if (remove) return `移除第 ${remove.beacon+1} 组插件塔`;
  const group = (i: number) => `第 ${i+1} 组插件塔`;
  const set = op["set-beacon"];
  if (set) return group(set.beacon) + " 换为 " + tower(set.value);
  const count = op["set-beacon-count"];
  if (count) return group(count.beacon) + ` 改为 ${count.count} 座`;
  const share = op["set-beacon-share"];
  if (share) return group(share.beacon) + " 共享 " + share.share;
  const insert = op["add-beacon-module"];
  if (insert) return group(insert.beacon) + " 添加 " + module(insert.module);
  const drop = op["remove-beacon-module"];
  if (drop) return group(drop.beacon) + ` 删除第 ${drop.module+1} 种插件`;
  const change = op["set-beacon-module"];
  if (change) return group(change.beacon) + ` 第 ${change.module+1} 种插件换为 ${module(change.value)}`;
  const amount = op["set-beacon-module-count"];
  if (amount) return group(amount.beacon) + ` 第 ${amount.module+1} 种插件改为 ${amount.count} 个`;
  return "插件操作 " + JSON.stringify(op);
}

/** Keep display and comparison on the same typed fields. A suggestion is
 * an ordered edit sequence, not a bag of defaults. Never replay a partial
 * configuration in the UI or claim a match for such a sequence. */
export function suggestionView({preset: original, host, matched_end}: Suggestion, processes: ProcessIndex | undefined, localize: Localize,
  {requested, ambient, edited, linked}: {
    requested?: Location; ambient?: Location; edited?: Endpoints; linked?: ReturnType<typeof linkedStation>;
  } = {}) {
  const {kind} = original;
  const choice = original.fields.find(f => f.select?.role === "process")?.select;
  const mode = choice?.role === "process" ? processes?.lookup(choice.value) : undefined;
  const route = mode?.route;
  const peer = original.fields.find(f => f["set-peer"])?.["set-peer"];
  // Static ports can outweigh or cancel the moving payload. The sign of
  // the net offer does not identify the endpoint the user asked about.
  const locked = matched_end ?? undefined;
  const assigned = host ? installationSite(host, requested, ambient) : undefined;
  const other = !route || route.fixed || edited ? undefined
    : locked === "peer" && !host ? "host" : locked === "host" && !peer ? "peer" : undefined;
  const pending = linked === "choose" ? other : undefined;
  const station = linked === "choose" ? undefined : linked;
  const ends = route ? edited ?? endpoints(route, assigned, ambient, peer ?? (other === "peer" ? station : undefined)) : undefined;
  if (ends && other === "host" && station && locationKey(station) !== locationKey(ambient)) ends.location = station;
  const issue = pending === "peer" ? "请先选择对端平台"
    : pending || (route && ends && missingHost(route, ends, ambient)) ? "请先选择地面站点" : undefined;
  const preset: Suggestion["preset"] = !ends || locationKey(peer) === locationKey(ends.peer) ? original : {...original, fields: peer
    ? original.fields.map(field => field["set-peer"] ? {"set-peer": ends.peer} : field)
    : [...original.fields, {"set-peer": ends.peer}]};
  const fields = preset.fields;
  const form = selectors(kind);
  const primary = form.find(s => fields.some(f => f.select?.role === s.role));
  const repeated = primary && fields.filter(f => f.select?.role === primary.role).length > 1;
  const wanted = new Map<Slot, Value>();
  let complete = !issue;
  const remember = (slot: Slot, value: Value) => {
    if (wanted.has(slot)) complete = false;
    wanted.set(slot, value);
  };
  const details: string[] = [];
  const name = (catalog: string, id: string) => {
    const title = localize(catalog, id);
    return title === id ? id : `${title}（${id}）`;
  };
  const graded = (catalog: string, v: IdWithQuality) =>
    `${name(catalog, v.id)}（${localize("quality", v.quality)}）`;
  const grade = (value: number | null) => value === null ? "自动" : value + " ℃";
  let selected: {value?: string | IdWithQuality; mode?: string} | undefined;
  let unavailable = false;
  const location = ends ? ends.location : mode ? assigned : requested;
  for (const field of fields) {
    const choice = field.select;
    if (choice) {
      const selector = form.find(s => s.role === choice.role);
      if (!selector) {
        complete = false;
        details.push(JSON.stringify(field));
        continue;
      }
      remember(choice.role, choice.value);
      if (choice.role === "process") {
        const { tile } = choice.value;
        if (tile) remember("tile", tile);
        if (!mode || !!mode.needs_tile !== !!tile) unavailable = true;
        else {
          if (mode.machine) {
            remember("machine", mode.machine);
            if (route) details.push("设备 " + graded("entity", mode.machine));
          }
          selected = {value: mode.machine, mode: tile ? mode.caption + " · " + name("tile", tile) : mode.caption};
        }
        if (repeated) details.push(JSON.stringify(choice.value));
      } else {
        if (route && choice.role === "item") continue;
        if (selector === primary && !selected) {
          selected = {value: choice.value};
          if (!repeated) continue;
        }
        const v = choice.value;
        details.push(selector.label + " " + (typeof v === "string" ? name(selector.catalog, v) : graded(selector.catalog, v)));
      }
    } else if (field["set-peer"]) {
      remember("peer", field["set-peer"]);
      if (!route) details.push("连接至 " + locationLabel(field["set-peer"], localize));
    } else if (field["set-launch"] !== undefined) {
      const launch = field["set-launch"];
      remember("launch", launch);
      details.push(typeof launch === "object" ? "指定发射井 " + name("entity", launch.silo)
        : launch === "weight" ? "自动选井 · 按重量" : "自动选井 · 按堆叠槽位");
    } else if (field["set-fuel"] !== undefined) {
      const fuel = field["set-fuel"];
      remember("fuel", fuel);
      details.push(!fuel ? "自动供燃料" : fuel.kind === "item" ? "燃料 " + graded("item", fuel.item)
        : `燃料 ${name("fluid", fuel.fluid)}（燃料温度 ${grade(fuel.temperature)}）`);
    } else if (field["set-neighbours"] !== undefined) {
      const n = field["set-neighbours"];
      remember("neighbours", n);
      details.push("相邻数 " + (n ?? "继承"));
    } else if (field["set-temperature"]) {
      const t = field["set-temperature"];
      const labels = {input: "入口温度", output: "出口温度", heat: "供热温度", fuel: "燃料温度"};
      for (const slot of ["input", "output", "heat", "fuel"] as const) {
        const value = t[slot];
        if (value === undefined) continue;
        if (slot === "fuel") complete = false; // edits part of an existing fuel
        else remember(slot, value);
        details.push(labels[slot] + " " + grade(value));
      }
    } else if (field.module) {
      const op = field.module;
      if (typeof op === "object" && op["replace-config"]) remember("modules", op["replace-config"].config);
      else complete = false;
      details.push(describeModules(op, graded));
    } else {
      complete = false;
      const inherited = form.find(s => s.role === field.inherit);
      details.push(inherited ? inherited.label + " 继承设备默认" : JSON.stringify(field));
    }
  }
  const displayed = route ? form.find(s => s.role === "item") : primary;
  if (route && selected) {
    const item = fields.find(f => f.select?.role === "item")?.select;
    if (item?.role === "item") selected.value = item.value;
    else unavailable = true;
  }
  const slots = [...wanted.keys()].sort();
  const shape = JSON.stringify([kind, locationKey(location ?? ambient), slots]);
  const selection = displayed && selected && !unavailable ? {
    kind, location, slots, shape, complete, field: displayed.role, catalog: displayed.catalog,
    label: displayed.role === "machine" || displayed.role === "process" ? "设备" : displayed.label,
    mode: selected.mode,
    key: JSON.stringify([shape, slots.map(s => identity(wanted.get(s)))]),
    name: typeof selected.value === "string" ? selected.value : selected.value?.id ?? "",
    quality: typeof selected.value === "string" ? undefined : selected.value?.quality,
  } : undefined;
  return { selection, details: details.join(" · "), unavailable, location, route, machine: mode?.machine, ends, preset, locked, pending, issue } as const;
}

/** One probe per row and requested set of slots, independent of the
 * number of names or of offers for both ports of the same machine. */
export function existingSelections(entries: readonly MechanicEntry[],
  choices: ReadonlyArray<ReturnType<typeof suggestionView>["selection"]>, ambient?: Location) {
  const shapes = new Map<string, Map<string, Map<string, Slot[]>>>();
  const wanted = new Set<string>();
  for (const choice of choices) {
    if (!choice?.complete) continue;
    wanted.add(choice.key);
    const key = locationKey(choice.location ?? ambient);
    const kinds = shapes.get(key) ?? new Map<string, Map<string, Slot[]>>();
    const byShape = kinds.get(choice.kind) ?? new Map<string, Slot[]>();
    byShape.set(choice.shape, choice.slots);
    kinds.set(choice.kind, byShape);
    shapes.set(key, kinds);
  }
  const existing = new Set<string>();
  if (!wanted.size) return existing;
  const home = locationKey(ambient);
  for (const entry of entries) {
    const m = entry.mechanic;
    const group = shapes.get(entry.location ? locationKey(entry.location) : home)?.get(m.type);
    if (!group) continue;
    for (const [shape, slots] of group) {
      const values = slots.map(slot => identity(m[slot]));
      if (values.includes(undefined)) continue; // Absent and automatic (null) differ.
      const key = JSON.stringify([shape, values]);
      if (!wanted.delete(key)) continue;
      existing.add(key);
      if (!wanted.size) return existing;
    }
  }
  return existing;
}
