import {locationKey} from './located.ts';
import type {Location} from '../runtime/types';
import type {NetworkModel} from './network';
import type {ElkNode, ElkExtendedEdge} from 'elkjs/lib/elk-api';

export const locationLayoutOptions = {
  'elk.algorithm': 'layered', 'elk.direction': 'RIGHT', 'elk.edgeRouting': 'ORTHOGONAL',
  'elk.spacing.nodeNode': '45', 'elk.layered.spacing.nodeNodeBetweenLayers': '100',
  'elk.layered.nodePlacement.strategy': 'NETWORK_SIMPLEX',
};
export const nodeLayoutSize = (node: NetworkModel['nodes'][number]) => ({id:node.id,
  width:node.kind==='mechanic'?145:115,
  height:Math.max(100,(node.kind==='mechanic'?48:38)*2+16+node.label.split('\n').length*26)});

/** Partition only the drawing. Keep all ports and transfers in the graph. */
export async function layoutLocations(model: NetworkModel, layout: (graph: ElkNode) => Promise<ElkNode>) {
  type Group = {
    id: string;
    location?: Location;
    nodes: typeof model.nodes;
    edges: ElkExtendedEdge[];
    inbound: Set<string>;
    outbound: Set<string>;
  };
  const groups = new Map<string, Group>();
  const owner = new Map<string, string>();
  for (const node of model.nodes) {
    const id = 'location:' + locationKey(node.location);
    if (!groups.has(id)) groups.set(id, {
      id, location: node.location, nodes: [], edges: [], inbound: new Set(), outbound: new Set(),
    });
    groups.get(id)!.nodes.push(node);
    owner.set(node.id, id);
  }

  const edge = (id: string, from: string, to: string) => ({id, sources:[from], targets:[to]});
  const links = new Map<string, ElkExtendedEdge>();
  for (const {id, source, target} of model.edges) {
    const from = owner.get(source)!, to = owner.get(target)!;
    if (from === to) {
      groups.get(from)!.edges.push(edge(id, source, target));
    } else {
      groups.get(from)!.outbound.add(source);
      groups.get(to)!.inbound.add(target);
      const key = JSON.stringify([from, to]);
      links.set(key, edge('cluster:' + key, from, to));
    }
  }

  // Give ELK an outer endpoint on either side so a delivery with three
  // outputs fans out instead of placing one output behind another. These
  // guides are neither production nodes nor selectable graph elements.
  const layouts = await Promise.all([...groups.values()].map(async group => {
    const children = group.nodes.map(nodeLayoutSize);
    const {edges, inbound, outbound} = group;
    if (inbound.size) {
      children.push({id:'in', width:1, height:1});
      for (const id of inbound) edges.push(edge('in:' + id, 'in', id));
    }
    if (outbound.size) {
      children.push({id:'out', width:1, height:1});
      for (const id of outbound) edges.push(edge('out:' + id, id, 'out'));
    }
    const graph = await layout({id:group.id, layoutOptions:locationLayoutOptions, children, edges});
    return {id: group.id, graph};
  }));
  const arranged = await layout({
    id:'locations', layoutOptions:{...locationLayoutOptions, 'elk.spacing.nodeNode':'100'},
    children:layouts.map(({id, graph}) => ({id, width:(graph.width??200)+80, height:(graph.height??120)+100})),
    edges:[...links.values()],
  });
  const offsets = new Map(arranged.children?.map(g => [g.id, {x:(g.x??0)+40, y:(g.y??0)+60}]));
  const positions = new Map<string, {x:number; y:number}>();
  for (const group of layouts) {
    const offset = offsets.get(group.id)!;
    for (const node of group.graph.children ?? []) {
      if (owner.has(node.id)) positions.set(node.id, {x:offset.x+(node.x??0)+75, y:offset.y+(node.y??0)+45});
    }
  }
  return {positions, groups:[...groups.values()], owner};
}
