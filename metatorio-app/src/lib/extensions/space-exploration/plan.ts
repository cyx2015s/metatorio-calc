import type {
  Editor_Serialize as Editor, Vehicle_Serialize as Vehicle, Service_Serialize as Service,
  FlightPlan_Serialize as FlightPlan, Zone_Serialize as Zone, Hold, Leg, ZoneKind, Parcel,
} from "$lib/runtime/space-exploration-bindings";
import { runtime } from "$lib/runtime/store.svelte";
import { richTextPlain } from "$lib/rich-text";

export type { Editor, Vehicle, FlightPlan, Zone, Service };
export type Method = Vehicle["type"];
export const methods = {
  rocket: ["货运火箭", "se-rocket-launch-pad"],
  cannon: ["投送炮", "se-delivery-cannon"],
  elevator: ["太空电梯", "se-space-elevator"],
  ship: ["飞船", "se-spaceship-console"],
  beam: ["能量束", "se-energy-transmitter-emitter"],
  capsule: ["载人舱", "se-space-capsule"],
  linked: ["联动箱", "se-linked-container"],
} satisfies Record<Method,[string,string]>;
export const methodKeys = Object.keys(methods) as Method[];

export const kinds: Record<ZoneKind,string> = {
  planet: "行星", moon: "卫星", orbit: "轨道", anomaly: "异常区",
  "asteroid-field": "小行星区", "asteroid-belt": "小行星带",
};
export function localize(type: string,name: string) {
  return richTextPlain(runtime.localizedName(type,name)) || name;
}

export type Choice = { value:string; name:string; detail?: string; icon?: string; kind?: string };
export function zoneChoices(zones:Zone[]) {
  return zones.map(z => ({
    value: String(z.id),
    name: z.name,
    detail: [kinds[z.kind], z.discovered ? "" : "未探索", "#" + z.id].filter(Boolean).join(" · "),
    icon: z.resource ?? undefined, kind: "entity",
  }));
}

export const number = (v:number | null) =>
  v == null ? "—" : v.toLocaleString("zh-CN", {maximumSignificantDigits:6});
export function parcel(editor:Editor, name?:string): Parcel {
  const id = name ?? ("iron-plate" in editor.stacks ? "iron-plate" : Object.keys(editor.stacks)[0]);
  return {item: {id, quality: "normal"}, count: editor.stacks[id] || 1};
}

function hold():Hold { return { cargo: [], liquids: [] }; }
function leg():Leg { return {booster:"rocket",recharge_mj:0,load:hold(),stores:hold()}; }

export function newVehicle(method:Method,editor:Editor,channel?:number):Vehicle {
  const {fleet,receiver_temperature} = editor.equipment;
  const first = (entries:object, preferred:string) =>
    preferred in entries ? preferred : Object.keys(entries)[0] ?? "";
  switch (method) {
    case "rocket":return {type:method,seconds:120,landing:"pad",cargo:[parcel(editor)]};
    case "cannon":return {type:method,recipe:null,quality:"normal"};
    case "elevator":return {type:method,seconds:60,train:{
      engine:first(fleet.engines,"locomotive"), engines:1, wagon:first(fleet.wagons,"cargo-wagon"),wagons:1,
      tank:first(fleet.tanks,"fluid-wagon"), tanks:0,
    },cable_at_orbit:false,up:{...hold(),cargo:[parcel(editor)]},down:hold()};
    case "beam":return {type:method,injectors:1,temperature: Math.min(500,receiver_temperature??500)};
    case "ship":return {type:method,seconds:600,stress:1,outbound:{...leg(),load:{...hold(),cargo:[parcel(editor)]}},inbound:leg()};
    case "capsule":return {type:method,seconds:60,cargo:[parcel(editor)],passenger_stacks:0};
    case "linked":return {type:method,seconds:1,cargo:[parcel(editor)],channel:channel??0};
  }
}

export function nextService(plan:FlightPlan, editor:Editor, source?:Service):Service {
  const zones = plan.survey.zones;
  const from = zones.find(z => z.surface===1) ?? zones.find(z=>z.home) ?? zones[0];
  const to = zones.find(z=>z.kind==="orbit" && z.parent===from.id) ?? zones.find(z=>z.id!==from.id) ?? from;
  const id = plan.services.reduce((n,s)=>Math.max(n,s.id),0)+1;
  if (source) return {...source, name:source.name+" 副本",id};
  return {
    id, name: "班次 " + String(id).padStart(2,"0"), from:from.id,to:to.id,cost:1,
    vehicle:newVehicle("rocket",editor),
  };
}
