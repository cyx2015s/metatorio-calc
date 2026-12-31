import type { DimensionValue, ResourceId } from "./runtime/types";

export const idParts = (key: ResourceId) => [key.namespace, key.id, key.revision] as const;
export const idLabel = (key: ResourceId) => `${key.id} · ${key.namespace} @${key.revision}`;
export function validResourceId(value: unknown): value is ResourceId {
  if (!value || typeof value !== "object") return false;
  const key = value as ResourceId;
  return typeof key.namespace === "string" && typeof key.id === "string" && Number.isInteger(key.revision);
}

export function dimensionKey(values?: DimensionValue[]) {
  return values?.map(({axis, member}) => JSON.stringify([idParts(axis), member])).sort().join(",") ?? "";
}

export function dimensionLabel(values?: DimensionValue[]) {
  return values?.map(({axis, member}) => `${idLabel(axis)} = ${member}`).join(" · ") ?? "";
}

export function validDimensions(values?: DimensionValue[]) {
  return values === undefined || (Array.isArray(values) && values.every(value =>
    validResourceId(value?.axis) && typeof value.member === "string"));
}
