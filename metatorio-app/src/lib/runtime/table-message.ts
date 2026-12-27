import type { MechanicScope } from "./mechanic-commands";
import type { AppMessage, DualVar, LocatedDualVar, Location, TableAction } from "./types";

// Scalar edits take no flow. A flow-bearing edit must pass each value through
// the owner's encoder, including all legs of a batch or expression.
export type TableEdit = TableAction<never> |
  (<F>(at: (flow: DualVar, location?: Location) => F) => TableAction<F>);

function located(flow: DualVar, location?: Location): LocatedDualVar {
  if (!location) throw new Error("宇宙工厂的流需要指定地点");
  return { location, flow };
}

export function tableMessage({ project, factory, kind }: MechanicScope, edit: TableEdit): AppMessage {
  if (kind === "universe") {
    const action = typeof edit === "function" ? edit(located) : edit;
    return { scope: "universe", action: { project, universe: factory, action: { table: action } } };
  }
  const action = typeof edit === "function" ? edit<DualVar>(flow => flow) : edit;
  return { scope: "factory", action: { project, factory, action: { table: action } } };
}
