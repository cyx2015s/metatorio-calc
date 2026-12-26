import { createExternalInputShortcuts, displayedCost } from "./external-input-shortcuts";
import type { MechanicFlowSelection } from "./mechanics/actions";
import { flowSelectionInitial } from "./mechanics/flow-selection";
import type { MechanicScope } from "./runtime/mechanic-commands";
import { runtime, type EditGuard } from "./runtime/store.svelte";
import type { DualVar, ExternalInputId, FactoryAction, FlowTarget, Location, UniverseAction } from "./runtime/types";

type FlowPicker = (request: MechanicFlowSelection & { respectAccessibility?: boolean }) => void;

/** 起步区与侧栏共用操作。每次打开选择器时固定工厂和地点，避免写到切换后的工厂。 */
export function createPlanningInputs(
  scope: MechanicScope, selectFlow: FlowPicker, notice: (text: string) => void,
  reveal: (destination: MechanicScope, id: number) => void,
) {
  const { project, factory, kind } = scope;
  const universe = kind === "universe";
  const current = () => runtime.mechanicFactory(scope);
  const shortcuts = createExternalInputShortcuts({
    getFactory: current,
    send: (message, expected) => message.scope === "universe"
      ? runtime.dispatchUniverse(message.action.project, message.action.universe, message.action.action, expected)
      : runtime.send(message, expected),
  }, scope);
  const here = () => universe ? runtime.universeAddLocation : undefined;
  let addingEnergy = $state(false);
  const pending = new Set<Promise<boolean>>();

  // 目标或外供失焦和点击规划可能接连发生。只等本工厂的写入，失败由原有诊断条显示。
  function save(work: Promise<unknown>) {
    const done = work.then(() => true, () => false);
    pending.add(done);
    void done.then(() => pending.delete(done));
    return done;
  }

  // Amounts, flows and expression rows all participate in flush(). A click
  // on Plan can follow a blur before the server has published the new value.
  function writeTarget(action: FactoryAction, located: UniverseAction, expected = runtime.captureEdit(project)) {
    const work = universe
      ? runtime.dispatchUniverse(project, factory, located, expected)
      : runtime.send({ scope: "factory", action: { project, factory, action } }, expected);
    void save(work);
    return work.catch(() => undefined); // The runtime displays any diagnostic.
  }

  function addTarget(onAdded: (id: number) => void) {
    const location = runtime.universeAddLocation;
    const expected = runtime.captureEdit(project);
    selectFlow({
      title: "添加生产目标",
      onSelectFlow: async (flow) => {
        const before = new Set(current()?.targets.map((t) => t.id));
        const saved = await writeTarget({ flow: { "add-to-target": { flow, amount: 1 } } },
          { "add-target": { flow: { location, flow }, amount: 1 } }, expected);
        if (!saved) return;
        const created = saved.created?.targets?.[0];
        if (created != null) return onAdded(created);
        const added = current()?.targets.filter((t) => !before.has(t.id));
        if (added?.length === 1) onAdded(added[0].id);
      },
    });
  }

  function editTarget(target: FlowTarget) {
    const location = target.location ?? runtime.universeAddLocation;
    const expected = runtime.captureEdit(project);
    const id = target.id;
    selectFlow({
      title: "更改目标流",
      ...flowSelectionInitial(target.flow),
      onSelectFlow: (flow) => {
        void writeTarget({ target: { "set-flow": { target: id, flow } } },
          { "set-target-flow": { target: id, flow: { location, flow } } }, expected);
      },
    });
  }

  function setAmount(target: FlowTarget, amount: number, expected: EditGuard) {
    const change = { target: target.id, amount };
    return writeTarget({ target: { "set-amount": change } }, { "set-target-amount": change }, expected);
  }

  function addInput() {
    const location = runtime.universeAddLocation;
    const expected = runtime.captureEdit(project);
    selectFlow({
      title: "添加外部输入流",
      respectAccessibility: false,
      onSelectFlow: (flow) => { void addFlow(flow, location, expected); },
    });
  }

  // 普通添加绝不替换已有成本。是否命中同一资源以 Runtime 的回执为准。
  function addFlow(flow: DualVar, location = runtime.universeAddLocation, expected = runtime.captureEdit(project)) {
    const work = universe
      ? runtime.dispatchUniverse(project, factory, { "add-external-input": { flow: { location, flow }, penalty: 1 } }, expected)
      : runtime.addExternalInputFlow(flow, 1, scope, expected);
    return save(work.then(({ existing_external_input: existing }) => {
      if (!existing) return notice("已添加外部输入");
      reveal(scope, existing.id);
      const scale = runtime.projectFor(scope)?.settings.time_scale ?? "seconds";
      if (existing.penalty == null) return notice(`外部输入 #${existing.id} 已存在，已保留原价。`);
      const { value, unit } = displayedCost(flow, existing.penalty, scale);
      notice(`外部输入 #${existing.id} 已存在，已保留原价 ${value}（${unit}）。可在该行编辑成本。`);
    }));
  }

  function setCost(flow: DualVar, penalty: number, location?: Location, expected?: EditGuard) {
    return save(shortcuts.setCost(flow, penalty, location, expected ?? runtime.captureEdit(project)));
  }

  function setInputPrice(input: ExternalInputId, penalty: number, expected: EditGuard) {
    const work = universe
      ? runtime.dispatchUniverse(project, factory, { "set-external-input-penalty": { input, penalty } }, expected)
      : runtime.setExternalInputPenalty(input, penalty, scope, expected);
    void save(work);
    return work; // 数字框还需要确认本次写入的修订号。
  }

  function setInputFlow(input: ExternalInputId, flow: DualVar, expected?: EditGuard, location?: Location) {
    if (!universe) return save(runtime.setExternalInputFlow(input, flow, scope, expected));
    if (!location) throw new Error("宇宙外供需要指定地点");
    return save(runtime.dispatchUniverse(project, factory, {
      "set-external-input-flow": { input, flow: { location, flow } },
    }, expected));
  }

  async function addFreeEnergy() {
    if (addingEnergy) return;
    addingEnergy = true;
    try {
      await save(shortcuts.addFreeEnergy(here(), runtime.captureEdit(project)));
    } finally {
      addingEnergy = false;
    }
  }

  return {
    scope, writeTarget, addTarget, editTarget, setAmount, addInput, addFlow, addFreeEnergy, setCost, setInputPrice, setInputFlow,
    get addingEnergy() { return addingEnergy; },
    get hasFreeEnergy() { return shortcuts.hasFreeEnergy(here()); },
    async flush() {
      while (pending.size) {
        if (!(await Promise.all(pending)).every(Boolean)) return false;
      }
      return true;
    },
  };
}

export type PlanningInputs = ReturnType<typeof createPlanningInputs>;
