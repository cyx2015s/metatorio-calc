import type { BlueprintExportResult } from "$lib/runtime/types";

type Port = BlueprintExportResult["connections"][number];
export type Connection = Port | BlueprintExportResult["output_chests"][number];
type Receiver = NonNullable<BlueprintExportResult["beacon_adjustments"]>[number]["receivers"][number];
export type MapFocus = Connection | Receiver;
export function receiverCenter(receiver: Receiver | null): [number, number] | null {
  const p = receiver?.center;
  return p && p[0] !== null && p[1] !== null ? [p[0], p[1]] : null;
}

export function assignedCapacity(receivers: Receiver[]): number | null {
  let assigned = 0;
  for (const { relative_capacity, utilization } of receivers) {
    if (relative_capacity === null || utilization === null) return null;
    assigned += relative_capacity * utilization;
  }
  return assigned;
}

export const percent = (v: number | null) => v === null ? "未知" : (v * 100).toFixed(2) + "%";

type Glyph = BlueprintExportResult["glyphs"][number];
type Side = Port["side"];

export const cardinal = { north: "北", east: "东", south: "南", west: "西" } satisfies Record<Side, string>;
const rotation = { north: 0, east: 1, south: 2, west: 3 } satisfies Record<Side, number>;
const colors: Record<Glyph["kind"], string> = {
  machine: "#56ccbc", beacon: "#c997ef", belt: "#849bb0", tunnel: "#d4e1f0",
  splitter: "#ffbc5f", inserter: "#fa8a78", pipe: "#63b6ff", pump: "#348fef",
  pole: "#dbde79", roboport: "#9bec87", circuit: "#78d7e1", storage: "#cdaa8b", other: "#d0d6d8",
};

export interface Viewport {
  width: number;
  height: number;
  scale: number;
  cx: number;
  cy: number;
}

/** Coordinates stay in the physical blueprint's tile system, including negative origins. */
export function tileAt(view: Viewport, x: number, y: number) {
  return {
    x: view.cx + (x - view.width / 2) / view.scale,
    y: view.cy + (y - view.height / 2) / view.scale,
  };
}

function arrow(ctx: CanvasRenderingContext2D, x: number, y: number, direction: number, length: number) {
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(direction * Math.PI / 2);
  ctx.beginPath();
  ctx.moveTo(0, -length);
  ctx.lineTo(length * 0.85, length * 0.6);
  ctx.lineTo(-length * 0.85, length * 0.6);
  ctx.fill();
  ctx.restore();
}

function paint(ctx: CanvasRenderingContext2D, g: Glyph, view: Viewport) {
  const { scale, width, height, cx, cy } = view;
  const w = g.width * scale, h = g.height * scale;
  const gap = scale > 5 ? 0.55 : 0;
  const machine = g.kind === "machine" || g.kind === "beacon";
  const directed = ["belt", "splitter", "tunnel", "inserter", "pump"].includes(g.kind);
  const dx = width / 2 - cx * scale, dy = height / 2 - cy * scale;
  for (const [x, y] of g.tiles) {
    const left = dx + x * scale, top = dy + y * scale;
    if (left > width || top > height || left + w < 0 || top + h < 0) continue;
    ctx.fillStyle = colors[g.kind];
    ctx.fillRect(left + gap, top + gap, Math.max(0.8, w - 2 * gap), Math.max(0.8, h - 2 * gap));
    if (machine && Math.min(w,h) >= 9) {
      ctx.fillStyle = g.kind === "machine" ? "#1e6969" : "#684486";
      const inset = Math.max(1.5, scale * 0.12);
      ctx.fillRect(left + inset, top + inset, w - inset * 2, h - inset * 2);
      ctx.strokeStyle = colors[g.kind];
      ctx.lineWidth = Math.max(1, scale * 0.085);
      ctx.beginPath();
      ctx.arc(left + w / 2, top + h / 2, 0.22 * Math.min(w,h), 0, Math.PI * 2);
      ctx.stroke();
      ctx.fillStyle = colors[g.kind];
      ctx.fillRect(left+w/2-scale*0.13, top+h/2-scale*0.13, scale*0.26, scale*0.26);
    } else if (g.kind === "roboport" && Math.min(w,h) >= 7) {
      ctx.fillStyle = "#254e3c";
      ctx.fillRect(left + w * .13, top + h * .13, w * .74, h * .74);
      ctx.fillStyle = colors.roboport;
      for (const u of [.32, .68]) for (const v of [.32, .68]) {
        ctx.fillRect(left + w * (u - .1), top + h * (v - .1), w * .2, h * .2);
      }
    } else if (directed && scale >= 7) {
      ctx.fillStyle = "#112432";
      // Factorio stores the pickup side of an inserter, unlike belt travel.
      const dir = rotation[g.direction] + (g.kind === "inserter" ? 2 : 0);
      arrow(ctx, left + w / 2, top + h / 2, dir, scale * 0.31);
    }
  }
}

interface Region {
  x: number; y: number; w: number; h: number;
}

/** The construction square is centred on the station, including even
 * and rectangular footprints. It does not expand from the collision box. */
export function constructionFields(data: BlueprintExportResult): Region[] {
  const radius = data.effective_options?.roboport?.construction_radius;
  if (!radius) return [];
  return data.glyphs.filter(g => g.kind === "roboport").flatMap(g =>
    g.tiles.map(([x, y]) => ({
      x: x + g.width / 2 - radius, y: y + g.height / 2 - radius,
      w: radius * 2, h: radius * 2,
    })));
}

export interface BeaconFocus {
  source: Region;
  footprint: Region | null;
  targets: Region[];
}

function reach(r: Region, radius: number): Region {
  return { x: r.x - radius, y: r.y - radius, w: r.w + 2 * radius, h: r.h + 2 * radius };
}

// Top-left tile coordinates allow half-open intersections even when a mod
// mixes odd and even dimensions. Mere contact with the edge is insufficient.
export function beaconFocus(glyphs: Glyph[], selected: Glyph, [x,y]: number[]): BeaconFocus | null {
  if (selected.kind !== "beacon" && selected.kind !== "machine") return null;
  const source = { x, y, w: selected.width, h: selected.height };
  const tower = selected.kind === "beacon";
  if (tower && selected.beacon_radius == null) return null;
  const footprint = tower ? reach(source, selected.beacon_radius!) : null;
  const targets: Region[] = [];
  for (const glyph of glyphs) {
    if (tower ? glyph.kind !== "machine" : glyph.kind !== "beacon" || glyph.beacon_radius == null) continue;
    const area = footprint ?? reach(source, glyph.beacon_radius!);
    for (const [left, top] of glyph.tiles) {
      if (left < area.x + area.w && top < area.y + area.h &&
          left + glyph.width > area.x && top + glyph.height > area.y) {
        targets.push({ x: left, y: top, w: glyph.width, h: glyph.height });
      }
    }
  }
  return { source, footprint, targets };
}

// Receiver coordinates refer to the actual exported entity, not the
// ordinal of a grouped glyph. Multiple receivers may use the same recipe.
export function receiverFocus(glyphs: Glyph[], [cx, cy]: [number, number]): BeaconFocus | null {
  for (const g of glyphs) {
    if (g.kind !== "machine") continue;
    const tile = g.tiles.find(([x, y]) => x + g.width / 2 === cx && y + g.height / 2 === cy);
    if (tile) return beaconFocus(glyphs, g, tile);
  }
  return null;
}

export function drawFactory(
  canvas: HTMLCanvasElement, data: BlueprintExportResult, view: Viewport, selected: Connection | null,
  coverage: BeaconFocus | null = null,
  fields: Region[] = [],
) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const { width, height, cx, cy, scale } = view;
  const px = Math.min(2, window.devicePixelRatio || 1);
  if (canvas.width !== Math.round(width * px)) canvas.width = Math.round(width * px);
  if (canvas.height !== Math.round(height * px)) canvas.height = Math.round(height * px);
  ctx.setTransform(px, 0, 0, px, 0, 0);
  ctx.clearRect(0, 0, width, height);
  const box = data.production_bounds;
  const left = width / 2 + (box.min_x - cx) * scale;
  const top = height / 2 + (box.min_y - cy) * scale;
  const w = box.width * scale, h = box.height * scale;
  ctx.fillStyle = "#1b3343";
  ctx.fillRect(left, top, w, h);
  if (scale >= 6) {
    ctx.strokeStyle = "#2d4859";
    ctx.lineWidth = 0.7;
    ctx.beginPath();
    for (let x = left; x <= Math.min(width, left+w); x += scale) {
      if (x < 0) continue;
      ctx.moveTo(x, top); ctx.lineTo(x, top+h);
    }
    for (let y = top; y <= Math.min(height, top+h); y += scale) {
      if (y < 0) continue;
      ctx.moveTo(left, y); ctx.lineTo(left+w, y);
    }
    ctx.stroke();
  }
  for (const glyph of data.glyphs) paint(ctx, glyph, view);
  ctx.strokeStyle = "#90a8b999";
  ctx.lineWidth = 1;
  ctx.strokeRect(left, top, w, h);
  if (fields.length) {
    ctx.save();
    ctx.translate(width / 2 - cx * scale, height / 2 - cy * scale);
    ctx.beginPath();
    for (const r of fields) ctx.rect(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
    ctx.fillStyle = colors.roboport + "1c";
    ctx.fill();
    ctx.setLineDash([5, 4]);
    ctx.strokeStyle = colors.roboport + "b3";
    ctx.stroke();
    // At overview scale the station may be smaller than a map arrow.
    // Outline its centre, leaving the dashed construction square to scale.
    const size = data.effective_options.roboport?.footprint;
    if (size && Math.max(...size) * scale < 14) {
      ctx.setLineDash([]);
      ctx.strokeStyle = colors.roboport;
      ctx.lineWidth = 1.5;
      for (const r of fields) {
        ctx.beginPath();
        ctx.arc((r.x + r.w / 2) * scale, (r.y + r.h / 2) * scale,
          Math.max(6, Math.hypot(...size) * scale / 2 + 1), 0, Math.PI * 2);
        ctx.stroke();
      }
    }
    ctx.restore();
  }
  if (coverage) {
    ctx.save();
    ctx.translate(width / 2 - cx * scale, height / 2 - cy * scale);
    ctx.fillStyle = "#08131da8";
    ctx.fillRect(box.min_x * scale, box.min_y * scale, w, h);
    if (coverage.footprint) {
      const r = coverage.footprint;
      ctx.strokeStyle = "#deb9ff";
      ctx.setLineDash([5, 4]);
      ctx.strokeRect(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
      ctx.setLineDash([]);
    }
    for (const r of [coverage.source, ...coverage.targets]) {
      const main = r === coverage.source;
      const color = main === !!coverage.footprint ? colors.beacon : colors.machine;
      ctx.fillStyle = color + "65";
      ctx.fillRect(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
      ctx.strokeStyle = main ? "#ffffff" : color;
      ctx.lineWidth = main ? 3 : 2;
      ctx.strokeRect(r.x * scale, r.y * scale, r.w * scale, r.h * scale);
    }
    ctx.restore();
  }
  for (const port of [...data.connections, ...(data.output_chests ?? [])]) {
    const x = width / 2 + (port.x + 0.5 - cx) * scale;
    const y = height / 2 + (port.y + 0.5 - cy) * scale;
    const color = "side" in port ? (port.output ? "#ffc676" : "#75dcff") : "#ffdc81";
    ctx.fillStyle = color;
    if ("side" in port) {
      const dir = rotation[port.side];
      const distance = scale/2 + 8;
      arrow(ctx, x + [0,1,0,-1][dir]*distance, y + [-1,0,1,0][dir]*distance, dir + (port.output ? 0 : 2), 6);
    } else {
      const r = Math.max(2.5, Math.min(scale * 0.38, 9));
      ctx.fillRect(x - r, y - r, r*2, r*2);
      ctx.strokeStyle = "#563514";
      ctx.lineWidth = 1.5;
      ctx.strokeRect(x - r, y - r, 2*r, 2*r);
      ctx.fillStyle = "#563514";
      ctx.fillRect(x - r, y - r / 3, 2*r, 1.5);
      ctx.fillRect(x - r / 5, y - r / 3, r*0.4, r*0.85);
    }
    if (selected === port) {
      ctx.beginPath();
      ctx.arc(x, y, Math.max(scale*0.8, 9), 0, 2*Math.PI);
      ctx.strokeStyle = "#0b1624"; ctx.lineWidth = 5; ctx.stroke();
      ctx.strokeStyle = color; ctx.lineWidth = 3; ctx.stroke();
    }
  }
}
