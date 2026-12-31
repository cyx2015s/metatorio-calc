import test from 'node:test';
import assert from 'node:assert/strict';
import { installLayoutEdits } from './layout-edits.cjs';

function fixture() {
  const factory = {id:{factory:3}, name:'local', mechanics:[{id:5, enabled:true}]};
  const universe = {...structuredClone(factory), id:{universe:3}, name:'space'};
  const project = {id:1, scopes:[factory, universe]};
  const errors = [];
  const host = {
    __layoutDocument:{projects:[project]},
    __catalogFrame:() => ({session:'test'}),
    reportError:error => errors.push(error),
  };
  installLayoutEdits(host);
  const edits = host.__layoutEdits;
  const send = (target, action, guard = {}) => edits.dispatch({
    message:{scope:'edit', action:{project:1, target, action}},
    expected:{session:'test', project:1, revision:edits.revision, context_generation:0, ...guard},
  });
  return {edits, errors, send, factory, universe};
}

test('unsupported fixture commands and invalid guards cannot publish a revision', () => {
  const {edits, errors, send, factory} = fixture();
  assert.throws(() => send({factory:3}, {solve:'auto-plan'}), /Unhandled fixture dispatch/);
  assert.throws(() => edits.dispatch({message:{scope:'history', action:{project:1, action:'undo'}}}), /Unhandled fixture dispatch/);
  assert.equal(errors.length, 2, 'unhandled calls surface even if the page catches the error');
  const rename = {'set-name':{name:'renamed'}};
  assert.throws(() => send({factory:3}, rename, {session:'previous'}), /project guard/);
  assert.throws(() => send({factory:3}, rename, {project:2}), /project guard/);
  assert.equal(factory.name, 'local');
  assert.deepEqual([edits.revision, edits.dirty], [0, []]);
});

test('only a changed physical row advances its owner’s solve generation', () => {
  const {edits, send, factory, universe} = fixture();
  const versions = () => [edits.revision, edits.version(factory), edits.version(universe)];
  const rename = {'set-name':{name:'renamed'}};
  assert.ok(send({universe:3}, rename).changed);
  assert.equal(send({universe:3}, rename).changed, false);
  assert.deepEqual([factory.name, universe.name], ['local','renamed']);
  assert.deepEqual(versions(), [1,0,0]);
  const disable = {'mechanic-list':{'set-enabled':{mechanic:5, enabled:false}}};
  assert.ok(send({factory:3}, disable).changed);
  assert.equal(send({factory:3}, disable).changed, false);
  assert.deepEqual([factory.mechanics[0].enabled, universe.mechanics[0].enabled], [false,true]);
  assert.deepEqual(versions(), [2,2,0]);
  assert.deepEqual(edits.dirty, [1]);
});
