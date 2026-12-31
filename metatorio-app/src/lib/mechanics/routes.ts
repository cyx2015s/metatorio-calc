/** Physical addresses in one solution. A channel is local to a balance.
 * Graph identity never depends on its label or on parsing a prototype id. */
import type { Location, FlowChannel, SolveDiagnostics } from '../runtime/types';
import { balanceKey, type ResourceRow } from '../flow-key.ts';
import { locationKey } from './located.ts';

export function port(resource: ResourceRow, channel: FlowChannel = 'shared', ambient?: Location) {
  const key = balanceKey(resource, ambient);
  const id = 'f:' + (channel === 'shared' ? key : JSON.stringify([key, channel]));
  return { id, key, flow: resource.flow, location: resource.location ?? ambient, dimensions:resource.dimensions, channel };
}
export type Port = ReturnType<typeof port>;

export interface Route {
  from: Port;
  to: Port;
  amount: number;
  heat?: { port: Port; watts: number };
}

export function physicalRoutes(transfers: SolveDiagnostics['transfers'], location?: Location | null) {
  const routes: Route[] = [];
  for (const t of transfers ?? []) {
    if (location !== undefined && locationKey(location) !== locationKey(t.from.location)) continue;
    if (t.amount == null || !(t.amount > 0)) continue;
    routes.push({
      from: port(t.from, t.from_channel),
      to: port(t.to, t.to_channel),
      amount: t.amount,
      heat: t.heat?.[1] ? { port:port(t.heat[0]), watts:t.heat[1] } : undefined,
    });
  }
  return routes;
}

/** Keep incoming utilities when an actual order depends on them. A
 * partially hidden conversion still has only one input. */
export function upstreamPorts(routes: Route[], targets: Set<string>) {
  const incoming = new Map<string, string[]>();
  const reached = new Set<string>();
  for (const {from,to,heat} of routes) {
    for (const p of heat ? [to,heat.port] : [to]) {
      const list = incoming.get(p.id) ?? [];
      list.push(from.id);
      incoming.set(p.id,list);
      if (targets.has(p.key) && (p.channel === 'outlet' || p.channel === 'shared')) reached.add(p.id);
    }
  }
  for (const id of reached) {
    for (const source of incoming.get(id) ?? []) reached.add(source);
  }
  return reached;
}

/** A row filter cuts at activities. Follow the remaining transfer network
 * in both directions, never across a hidden port or unrelated component.
 * Each port and allocation is visited at most once. */
export function visibleRoutes(routes: Route[], visible: (p: Port) => boolean, anchors?: Iterable<string>) {
  const incident = new Map<string, number[]>();
  const selected = new Set<number>();
  const result: Route[] = [];
  for (const route of routes) {
    if (!visible(route.from)) continue;
    const ports = [route.to];
    if (route.heat) ports.push(route.heat.port);
    const shown = ports.filter(visible);
    if (!shown.length) continue;
    if (anchors) for (const p of [route.from, ...shown]) {
      const list = incident.get(p.id) ?? [];
      list.push(result.length);
      incident.set(p.id, list);
    }
    result.push(route);
  }
  if (!anchors) return result;
  const reached = new Set(anchors);
  for (const id of reached) {
    for (const index of incident.get(id) ?? []) {
      if (selected.has(index)) continue;
      selected.add(index);
      const {from, to, heat} = result[index];
      reached.add(from.id);
      if (visible(to)) reached.add(to.id);
      if (heat && visible(heat.port)) reached.add(heat.port.id);
    }
  }
  return result.filter((_,i) => selected.has(i));
}
