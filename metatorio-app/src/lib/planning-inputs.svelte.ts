import { createExternalInputShortcuts, FREE_ENERGY_FLOWS } from "./external-input-shortcuts";
import type { MechanicFlowSelection } from "./mechanics/actions";
import { flowSelectionInitial } from "./mechanics/flow-selection";
import { locationKey } from "./mechanics/located";
import type { MechanicScope } from "./runtime/mechanic-commands";
import { runtime } from "./runtime/store.svelte";
import type { FactoryAction, FlowTarget } from "./runtime/types";

type FlowPicker = (request: MechanicFlowSelection & { respectAccessibility?: boolean }) => void;

/** 起步区与侧栏共用操作。每次打开选择器时固定工厂和地点，避免写到切换后的工厂。 */
export function createPlanningInputs(scope: MechanicScope, selectFlow: FlowPicker) {
  const { project, factory, kind } = scope;
  const universe = kind === "universe";
  const current = () => runtime.mechanicFactory(scope);
  const send = (action: FactoryAction) =>
    runtime.send({ scope: "factory", action: { project, factory, action } });
  const shortcuts = createExternalInputShortcuts(
    { getFactory: current, send: (message) => runtime.send(message) },
    { project, factory },
  );
  let addingEnergy = $state(false);
  const pending = new Set<Promise<boolean>>();

  // 数量框失焦和点击规划可能接连发生。只等本工厂的写入，失败由原有诊断条显示。
  function save(work: Promise<unknown>) {
    const done = work.then(() => true, () => false);
    pending.add(done);
    void done.then(() => pending.delete(done));
    return done;
  }

  function addTarget(onAdded: (id: number) => void) {
    const location = runtime.universeAddLocation;
    selectFlow({
      title: "添加生产目标",
      onSelectFlow: async (flow) => {
        const before = new Set(current()?.targets.map((t) => t.id));
        const saved = await save(universe
          ? runtime.dispatchUniverse(project, factory, { "add-target": { flow: { location, flow }, amount: 1 } })
          : send({ flow: { "add-to-target": { flow, amount: 1 } } }));
        if (!saved) return;
        const added = current()?.targets.find((t) => !before.has(t.id));
        if (added) onAdded(added.id);
      },
    });
  }

  function editTarget(target: FlowTarget) {
    const location = target.location ?? runtime.universeAddLocation;
    selectFlow({
      title: "更改目标流",
      ...flowSelectionInitial(target.flow),
      onSelectFlow: (flow) => {
        void save(universe
          ? runtime.dispatchUniverse(project, factory, { "set-target-flow": { target: target.id, flow: { location, flow } } })
          : send({ target: { "set-flow": { target: target.id, flow } } }));
      },
    });
  }

  function setAmount(target: FlowTarget, amount: number) {
    const change = { target: target.id, amount };
    return save(universe
      ? runtime.dispatchUniverse(project, factory, { "set-target-amount": change })
      : send({ target: { "set-amount": change } }));
  }

  function addInput() {
    const location = runtime.universeAddLocation;
    selectFlow({
      title: "添加外部输入流",
      respectAccessibility: false,
      onSelectFlow: (flow) => {
        void save(universe
          ? runtime.dispatchUniverse(project, factory, { "add-external-input": { flow: { location, flow }, penalty: 1 } })
          : send({ "external-input": { add: { input: { id: 0, flow, penalty: 1 } } } }));
      },
    });
  }

  function energyInputs() {
    const here = locationKey(runtime.universeAddLocation);
    return current()?.external_inputs.filter((i) => !universe || locationKey(i.location) === here) ?? [];
  }

  async function addLocatedEnergy() {
    const location = runtime.universeAddLocation;
    const inputs = energyInputs();
    for (const flow of FREE_ENERGY_FLOWS) {
      const old = inputs.find((input) => input.flow === flow);
      if (old?.penalty === 0) continue;
      await runtime.dispatchUniverse(project, factory, old
        ? { "set-external-input-penalty": { input: old.id, penalty: 0 } }
        : { "add-external-input": { flow: { location, flow }, penalty: 0 } });
    }
  }

  async function addFreeEnergy() {
    if (addingEnergy) return;
    addingEnergy = true;
    try {
      await save(universe ? addLocatedEnergy() : shortcuts.addFreeEnergy());
    } finally {
      addingEnergy = false;
    }
  }

  return {
    addTarget, editTarget, setAmount, addInput, addFreeEnergy,
    get addingEnergy() { return addingEnergy; },
    get hasFreeEnergy() {
      const inputs = energyInputs();
      return FREE_ENERGY_FLOWS.every((flow) => inputs.some((i) => i.flow === flow && i.penalty === 0));
    },
    async flush() {
      while (pending.size) {
        if (!(await Promise.all(pending)).every(Boolean)) return false;
      }
      return true;
    },
  };
}

export type PlanningInputs = ReturnType<typeof createPlanningInputs>;
