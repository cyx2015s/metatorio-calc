import { createExternalInputShortcuts, displayedCost } from "./external-input-shortcuts";
import type { MechanicFlowSelection } from "./mechanics/actions";
import { flowSelectionInitial } from "./mechanics/flow-selection";
import type { MechanicScope } from "./runtime/mechanic-commands";
import { tableMessage, type TableEdit } from "./runtime/table-message.ts";
import { runtime, type EditGuard } from "./runtime/store.svelte";
import type { DualVar, ExternalInputId, FlowTarget, Location } from "./runtime/types";

type FlowPicker = (request: MechanicFlowSelection & { respectAccessibility?: boolean }) => void;

/** 起步区与侧栏共用操作。每次打开选择器时固定工厂和地点，避免写到切换后的工厂。 */
export function createPlanningInputs(
  scope: MechanicScope, selectFlow: FlowPicker, notice: (text: string) => void,
  reveal: (destination: MechanicScope, id: number) => void,
) {
  const { project, kind } = scope;
  const universe = kind === "universe";
  const current = () => runtime.mechanicFactory(scope);
  const shortcuts = createExternalInputShortcuts({
    getFactory: current,
    send: (message, expected) => runtime.send(message, expected),
  }, scope);
  const inputLocation = () => universe ? runtime.universeLocations.inputs : undefined;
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
  function writeTarget(edit: TableEdit, expected = runtime.captureEdit(project)) {
    const work = runtime.send(tableMessage(scope, edit), expected);
    void save(work);
    return work.catch(() => undefined); // The runtime displays any diagnostic.
  }

  function addTargetFlow(flow: DualVar, location = runtime.universeAddLocation, expected?: EditGuard) {
    return writeTarget(at => ({ target: { add: { flow: at(flow, location), amount: 1 } } }), expected);
  }

  function addTarget(onAdded: (id: number) => void) {
    const location = runtime.universeAddLocation;
    const expected = runtime.captureEdit(project);
    selectFlow({
      title: "添加生产目标",
      onSelectFlow: async (flow) => {
        const before = new Set(current()?.targets.map((t) => t.id));
        const saved = await addTargetFlow(flow, location, expected);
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
        void writeTarget(at => ({ target: { "set-flow": { target: id, flow: at(flow, location) } } }), expected);
      },
    });
  }

  function setAmount(target: FlowTarget, amount: number, expected: EditGuard) {
    return writeTarget({ target: { "set-amount": { target: target.id, amount } } }, expected);
  }

  function addInput() {
    const location = inputLocation();
    const expected = runtime.captureEdit(project);
    selectFlow({
      title: "添加外部输入流",
      respectAccessibility: false,
      onSelectFlow: (flow) => { void addFlow(flow, location, expected); },
    });
  }

  // 普通添加绝不替换已有成本。是否命中同一资源以 Runtime 的回执为准。
  function addFlow(flow: DualVar, location = inputLocation(), expected = runtime.captureEdit(project)) {
    const work = runtime.addExternalInputFlow(flow, 1, scope, expected, location);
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
    const work = runtime.setExternalInputPenalty(input, penalty, scope, expected);
    void save(work);
    return work; // 数字框还需要确认本次写入的修订号。
  }

  function setInputFlow(input: ExternalInputId, flow: DualVar, expected?: EditGuard, location?: Location) {
    return save(runtime.setExternalInputFlow(input, flow, scope, expected, location));
  }

  function startInputDrag() {
    const expected = runtime.captureEdit(project);
    return (order: ExternalInputId[]) => save(runtime.reorderExternalInputs(order, scope, expected));
  }

  function removeInput(input: ExternalInputId) {
    return save(runtime.removeExternalInput(input, scope));
  }

  async function addFreeEnergy() {
    if (addingEnergy) return;
    addingEnergy = true;
    try {
      await save(shortcuts.addFreeEnergy(inputLocation(), runtime.captureEdit(project)));
    } finally {
      addingEnergy = false;
    }
  }

  return {
    scope, writeTarget, addTarget, addTargetFlow, editTarget, setAmount,
    addInput, addFlow, addFreeEnergy, setCost, setInputPrice, setInputFlow, startInputDrag, removeInput,
    get addingEnergy() { return addingEnergy; },
    get hasFreeEnergy() { return shortcuts.hasFreeEnergy(inputLocation()); },
    async flush() {
      while (pending.size) {
        if (!(await Promise.all(pending)).every(Boolean)) return false;
      }
      return true;
    },
  };
}

export type PlanningInputs = ReturnType<typeof createPlanningInputs>;
