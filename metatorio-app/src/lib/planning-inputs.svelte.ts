import { createExternalInputShortcuts, displayedCost } from "./external-input-shortcuts";
import type { FlowSelection } from "./mechanics/flow-selection";
import { scopeMessage, scopeResource, type ScopeAddress } from "./runtime/scope";
import { runtime, type EditGuard } from "./runtime/store.svelte";
import type { DualVar, ExternalInputId, FlowTarget, Location, ScopeAction } from "./runtime/types";

type FlowPicker = (request: FlowSelection) => void;

/** 起步区与侧栏共用操作。每次打开选择器时固定工厂和地点，避免写到切换后的工厂。 */
export function createPlanningInputs(
  scope: ScopeAddress, selectFlow: FlowPicker, notice: (text: string) => void,
  reveal: (destination: ScopeAddress, id: number) => void,
) {
  const { project } = scope;
  const universe = scope.target.universe != null;
  const current = () => runtime.productionTable(scope);
  const shortcuts = createExternalInputShortcuts({
    getFactory: current,
    send: (message, expected) => runtime.send(message, expected),
  }, scope);
  const inputLocation = () => universe ? runtime.universeLocations.inputs : undefined;
  const targetLocation = () => universe ? runtime.universeAddLocation : undefined;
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
  function writeTarget(action: ScopeAction, expected = runtime.captureEdit(project)) {
    const work = runtime.send(scopeMessage(scope, action), expected);
    void save(work);
    return work.catch(() => undefined); // The runtime displays any diagnostic.
  }

  function addTargetFlow(flow: DualVar, location = targetLocation(), expected?: EditGuard) {
    const resource = scopeResource(scope, flow, location);
    return writeTarget({ target: { add: { resource, amount: 1 } } }, expected);
  }

  function addTarget(onAdded: (id: number) => void) {
    const location = targetLocation();
    const expected = runtime.captureEdit(project);
    selectFlow({
      title: "添加生产目标",
      onSelectFlow: async (flow) => {
        // A synchronization can include other editors' inserts. Only the
        // receipt identifies the target added by this picker.
        const created = (await addTargetFlow(flow, location, expected))?.created.targets[0];
        if (created != null) onAdded(created);
      },
    });
  }

  function setTargetFlow(target: FlowTarget["id"], flow: DualVar, expected: EditGuard, location?: Location) {
    const resource = scopeResource(scope, flow, location);
    return writeTarget({ target: { "set-flow": { target, resource } } }, expected);
  }

  function editTarget({id, flow, location}: FlowTarget) {
    const expected = runtime.captureEdit(project);
    selectFlow({
      title: "更改目标流",
      initialFlow: flow,
      onSelectFlow: next => { void setTargetFlow(id, next, expected, location); },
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
    scope, targetLocation, writeTarget, addTarget, addTargetFlow, editTarget, setTargetFlow, setAmount,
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
