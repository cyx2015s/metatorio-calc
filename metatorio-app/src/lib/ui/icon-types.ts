export const syntheticIconUrls: Record<string, string> = {
  Electricity: "/icons/electricity.png",
  Heat: "/icons/heat.png",
  HeatAt: "/icons/heat.png",
  HeatSupply: "/icons/heat.png",
  FluidHeat: "/icons/fluid-heat.png",
  FluidFuel: "/icons/fluid-fuel.png",
  ItemFuel: "/icons/item-fuel.png",
  RocketSlotCapacity: "/icons/rocket-capacity.png",
  RocketWeightCapacity: "/icons/rocket-capacity.png",
  Pollution: "/icons/pollution.svg",
  Custom: "/icons/custom-flow.svg",
  Resource: "/icons/custom-flow.svg",
  Unknown: "/icons/unknown-flow.svg",
};

/** Prototype IDs may have the same spelling as an abstract flow. */
export function syntheticIcon(type: string, name: string): string | undefined {
  return type === "flow" ? syntheticIconUrls[name] : undefined;
}

/** 原型归类必须与 Rust 图标生成目录一致，机器/资源等实体子类归入 entity。 */
export function iconTypeForKind(kind: string): string {
  if (kind === "module") return "item";
  if (["item", "recipe", "fluid", "quality", "technology", "planet", "surface", "tile", "space-location", "asteroid-chunk", "utility"].includes(kind)) return kind;
  return "entity";
}
