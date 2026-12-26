import test from 'node:test';
import assert from 'node:assert/strict';
import { MechanicCommands } from '../src/lib/runtime/mechanic-commands.ts';

function fixture() {
  const first = {mechanics: [
    {id: 1, mechanic: {type: 'recipe'}},
    {id: 2, mechanic: {type: 'mining'}},
    {id: 3, mechanic: {type: 'tile-extract'}},
  ]};
  const second = {mechanics: [{id: 1, mechanic: {type: 'boiler'}}]};
  const factories = new Map([['10:20', first], ['11:20', second]]);
  const messages = [];
  const host = {
    getFactory: ({project, factory}) => factories.get(`${project}:${factory}`) ?? null,
    async send(message) {
      messages.push(message);
      const action = message.action.action;
      const added = action['add-local-mechanic'] || action['mechanic-list']?.add;
      return {created:{mechanics:added ? [42] : []}};
    },
  };
  const scope = {project: 10, factory: 20};
  return {first, factories, messages, host, scope, commands: new MechanicCommands(host, scope)};
}

test('captured scope and mechanism kind do not follow later selection or caller mutation', async () => {
  const {commands, scope, messages} = fixture();
  scope.project = 11;
  await commands.setMachine(1, 'assembler', 'rare');
  assert.equal(messages[0].action.project, 10);
  assert.equal(messages[0].action.factory, 20);
  assert.deepEqual(messages[0].action.action.mechanic.action,
    {recipe: {'set-machine': {machine: {id: 'assembler', quality: 'rare'}}}});
  assert.ok(Object.isFrozen(commands.scope));
});

test('shared machine edit retains heterogeneous recipe, mining and tile extraction actions', async () => {
  const {commands, messages} = fixture();
  for (const id of [1, 2, 3]) await commands.setMachine(id, 'machine', 'legendary');
  assert.deepEqual(messages.map(message => Object.keys(message.action.action.mechanic.action)[0]),
    ['recipe', 'mining', 'tile-extract']);
});

test('a multi-step reorder reads fresh snapshots and keeps its original factory over awaits', async () => {
  const {commands, host, first, messages} = fixture();
  host.send = async message => {
    messages.push(message);
    const {mechanic, position} = message.action.action['mechanic-list'].reorder;
    first.mechanics = structuredClone(first.mechanics);
    const index = first.mechanics.findIndex(entry => entry.id === mechanic);
    first.mechanics.splice(position, 0, ...first.mechanics.splice(index, 1));
    await Promise.resolve();
  };
  await commands.reorderMechanics([3, 2, 1]);
  assert.deepEqual(first.mechanics.map(entry => entry.id), [3, 2, 1]);
  assert.equal(messages.length, 2);
  assert.ok(messages.every(message => message.action.project === 10 && message.action.factory === 20));
});

test('deleted factory cannot redirect an old editor callback to another factory', async () => {
  const {commands, factories, messages} = fixture();
  factories.delete('10:20');
  await assert.rejects(commands.cloneMechanic(1), /目标工厂已不存在/);
  assert.equal(messages.length, 0);
});

test('failed dispatch aborts reorder instead of continuing with partial assumptions', async () => {
  const {commands, host, messages} = fixture();
  host.send = async message => { messages.push(message); throw new Error('dispatch rejected'); };
  await assert.rejects(commands.reorderMechanics([3, 2, 1]), /dispatch rejected/);
  assert.equal(messages.length, 1);
});

test('module edits use the current mechanism kind within the captured factory', async () => {
  const {commands, first, messages} = fixture();
  first.mechanics[0].mechanic.type = 'mining';
  await commands.setModuleSlot(1, 0, 'speed-module-3', 'legendary');
  assert.deepEqual(messages[0].action.action.mechanic.action,
    {mining: {module: {'set-module-slot': {slot: 0, module: {id: 'speed-module-3', quality: 'legendary'}}}}});
  await assert.rejects(commands.moduleMessage(3, 'clear-modules'), /不支持模块配置/);
  assert.equal(messages.length, 1);
});

test('fusion edits use their own action tags and support inherited neighbours',async()=>{
 const {commands,first,messages}=fixture();
 first.mechanics.push({id:4,mechanic:{type:'fusion-reactor'}},{id:5,mechanic:{type:'fusion-generator'}});
 await commands.setReactor(4,'fusion-reactor','rare');
 await commands.setNeighbours(4,null);
 await commands.setFuel(4,{kind:'item',item:{id:'fusion-power-cell',quality:'normal'}});
 await commands.setGenerator(5,'fusion-generator','legendary');
 await commands.setTemperature(5,{input:4000000});
 assert.deepEqual(messages.map(m=>Object.keys(m.action.action.mechanic.action)[0]),['fusion-reactor','fusion-reactor','fusion-reactor','fusion-generator','set-temperature']);
 assert.equal(messages[1].action.action.mechanic.action['fusion-reactor']['set-neighbours'].neighbours,null);
 assert.deepEqual(messages[4].action.action.mechanic.action['set-temperature'],{input:4000000});
});

test('temperatures do not need a type lookup and resolve one captured scope per write', async () => {
  const {scope, host, messages} = fixture();
  let resolutions = 0;
  host.getFactory = () => {
    resolutions++;
    return {get mechanics() { throw new Error('temperature must not scan the document'); }};
  };
  const commands = new MechanicCommands(host, {...scope, kind: 'universe'});
  scope.factory = 42;
  const edits = [{input: 4000000}, {output: 250}, {fuel: null}, {heat: 5000.01}];
  for (const edit of edits) await commands.setTemperature(1, edit);
  assert.equal(resolutions, edits.length);
  assert.deepEqual(messages, edits.map(edit => ({
    scope: 'universe',
    action: {project: 10, universe: 20, action: {mechanic: {mechanic: 1, action: {'set-temperature': edit}}}},
  })));
  await assert.rejects(commands.setTemperature(1, {input: NaN}), /有限数值/);
  await assert.rejects(commands.setTemperature(1, {heat: Infinity}), /有限数值/);
  assert.equal(messages.length, edits.length, 'non-finite drafts must not serialize as null');
});

test('universe list actions and raw orbital cargo retain their distinct semantics', async () => {
  const {scope, host, messages} = fixture();
  host.getFactory = () => ({
    mechanics: [
      {id: 1, mechanic: {type: 'local', location: {kind: 'space'}, mechanic: {type:'item-launch'}}},
      {id: 9, mechanic: {type: 'orbital-drop', location: {kind: 'planet', name:'nauvis'}}},
      {id: 10, get mechanic() { throw new Error('unrelated mechanism projected'); }},
    ],
    get targets() { throw new Error('unrelated targets projected'); },
  });
  host.universeAddLocation = () => ({kind: 'space'});
  const commands = new MechanicCommands(host, {...scope, kind: 'universe'});
  assert.equal(await commands.addMechanic('generator'), 42);
  await commands.cloneMechanic(1);
  await commands.reorderMechanic(1, 1);
  await commands.setMechanicEnabled(1, false);
  await commands.setItem(9, 'iron-plate');
  await commands.setItem(1, 'steel-plate');
  await commands.removeMechanic(1);
  assert.deepEqual(messages.map(m => m.action.action), [
    {'add-local-mechanic': {location: {kind:'space'}, kind:'generator'}},
    {'clone-mechanic': {mechanic:1}},
    {'reorder-mechanic': {mechanic:1, position:1}},
    {'set-mechanic-enabled': {mechanic:1, enabled:false}},
    {'set-transport-item': {mechanic:9, item: {id:'iron-plate', quality:'normal'}}},
    {mechanic: {mechanic:1, action:{'item-launch': {'set-item': {item: {id:'steel-plate', quality:'normal'}}}}}},
    {'remove-mechanic': {mechanic:1}},
  ]);
  assert.ok(messages.every(m => m.scope === 'universe' && m.action.universe === 20));
});

test('new mechanism selection uses the receipt even when the list grows again', async () => {
  const {commands, host, first} = fixture();
  host.send = async () => {
    first.mechanics.push({id: 21, mechanic: {type:'recipe'}}, {id: 22, mechanic: {type:'recipe'}});
    return {created:{mechanics:[21]}};
  };
  assert.equal(await commands.addMechanic('recipe'), 21);
  host.send = async () => ({created:{mechanics:[]}});
  assert.equal(await commands.addMechanic('recipe'), undefined);
});
