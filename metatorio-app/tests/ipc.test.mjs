import test, { afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { mockIPC, clearMocks } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import * as client from '../src/lib/runtime/client.ts';
import { compactNumber } from '../src/lib/format.ts';
import { formatStat } from '../src/lib/ui/hover-model.ts';

globalThis.window = { crypto: webcrypto };
globalThis.crypto ??= webcrypto;
afterEach(() => clearMocks());

test('generated commands preserve wire names, argument casing and UI adapters', async () => {
  const calls = [];
  mockIPC((command, args) => { calls.push([command, args]); return 'reply'; });
  const flow = { Item: { id: 'iron-plate', quality: 'normal' } };
  assert.equal(await client.prototypeDetail('ctx', 'item', 'iron-plate', 'detail-plugin'), 'reply');
  const pin = { session: 'app', context_id: 'ctx', stamp: { installation: 8, locale: 17 } };
  await client.suggest(pin, flow, 'recipe-plugin', 'rare', 40);
  const request = {session: 'app', revision: 7, project: 1, scope: {factory: 2}, context_generation: 19};
  await client.mechanicOptions(request, 12, {'beacon-module': {beacon: 3}});
  await client.loadGameContext('factorio.exe');
  const message = { scope: 'application', action: { 'new-project': { name: 'test' } } };
  await client.dispatch(message);
  await client.dispatch(message, null);
  const expected = { session: 'browser', project: 1, revision: 12, context_generation: 9 };
  const prices = [{flow: 'Electricity', penalty: 0}, {flow, penalty: 4.5}];
  const edit = { scope: 'factory', action: { project: 1, factory: 2, action: {
    table: { 'external-input': { 'set-prices': { prices } } },
  } } };
  await client.dispatch(edit, expected);
  const rename = { scope: 'edit', action: { project: 1, target: { universe: 2 }, action: {
    'set-name': { name: 'Orbit' },
  } } };
  await client.dispatch(rename, expected);
  const universe = {...request, scope:{universe: 3}};
  await client.mechanicOptions(universe, 19, {prototype:'machine'});
  const template = {kind:'plant'}, location = {kind:'planet',name:'nauvis'};
  await client.mechanicOptions(universe, {template, location}, {prototype:'item'});
  await client.previewTemplate(universe, template, location);
  assert.deepEqual(calls, [
    ['prototype_detail', { contextId: 'ctx', kind: 'item', name: 'iron-plate', provider: 'detail-plugin' }],
    ['suggest', { pin, flow, provider: 'recipe-plugin', search: 'rare', offset: 40 }],
    ['mechanic_options', {request, mechanic: 12, field: {'beacon-module': {beacon: 3}}}],
    ['load_game_context', { executablePath: 'factorio.exe', modDir: null }],
    ['dispatch', { message, expected: undefined }],
    ['dispatch', { message, expected: null }],
    ['dispatch', { message: edit, expected }],
    ['dispatch', { message: rename, expected }],
    ['mechanic_options', {request: universe, mechanic: 19, field: {prototype:'machine'}}],
    ['mechanic_options', {request: universe, mechanic: {template, location}, field: {prototype:'item'}}],
    ['preview_template', {request: universe, template, location}],
  ]);
  // The legacy one-argument JS call omits undefined on Tauri's JSON boundary.
  assert.deepEqual(JSON.parse(JSON.stringify(calls[4][1])), {message});
});

test('generated dispatch preserves both nulls when clearing the project quality limit', async () => {
  const calls = [];
  mockIPC((command, args) => { calls.push([command, JSON.parse(JSON.stringify(args))]); });
  const expected = {session: 'browser', project: 1, revision: 12, context_generation: 9};
  const message = {scope: 'settings', action: {project: 1, target: null, action: {
    'set-value': {field: 'quality_limit', value: null},
  }}};
  await client.dispatch(message, expected);
  assert.deepEqual(calls, [['dispatch', {message, expected}]]);
});

test('a local edit trial sends the exact guarded command and propagates stale rejection', async () => {
  const calls = [];
  const expected = {session:'browser', project:1, revision:12, context_generation:9};
  const message = {scope:'edit', action:{project:1, target:{universe:2}, action:{
    mechanic:{mechanic:7, action:{select:{role:'resource',value:'petroleum'}}},
  }}};
  const effect = {machine:{id:'pumpjack', quality:'rare'}, removed_modules:2,
    cleared_fields:[], issues:['当前配方不允许使用剩余插件']};
  const stale = {code:'stale-edit', message:'配置已改变'};
  mockIPC((command, args) => {
    calls.push([command, args]);
    return calls.length === 1 ? effect : Promise.reject(stale);
  });
  assert.deepEqual(await client.previewLocalEdit(message, expected), effect);
  await assert.rejects(client.previewLocalEdit(message, expected), e => e === stale);
  assert.deepEqual(calls, Array(2).fill(['preview_local_edit', {message, expected}]));
});

test('string and structured command errors still reject without result wrapping', async () => {
  for (const error of ['failure', { code: 'invalid-command', message: 'invalid' }]) {
    mockIPC(() => Promise.reject(error));
    await assert.rejects(client.syncDocument(null), actual => actual === error);
  }
});

test('typed event subscriptions retain payloads and support unlisten', async () => {
  mockIPC(() => {}, { shouldMockEvents: true });
  const cases = [
    ['auto-plan-progress', client.onAutoPlanProgress, { session: 's', project: 1, target: {factory: 2}, run_id: 3, running: true, stage: 'solving', variables: 10, constraints: 4 }],
    ['solve-result', client.onSolveResult, {session:'s',scope:'factory',result:{project:1,factory:2,revision:3,
      status: {status: 'solved', cost: 4, mechanics: [], flows: [] }, report: {} }}],
    ['solve-result', client.onSolveResult, {session:'s',scope:'universe',result:{project:1,universe:2,revision:3,
      status: {status: 'solved', cost: 4, mechanics: [], flows: [] }, report: {} }}],
    ...[{factory:2},{universe:2}].map(target=>['solve-error', client.onSolveError, {session:'s',project:1,target,revision:3,
      diagnostic:{code:'solver',message:'failure',no_provider:[],no_consumer:[],flows:[]}}]),
    ['command-error', client.onCommandError, ['failure', { code: 'invalid', message: 'failure' }]],
    ['document-changed', client.onDocumentChanged, 42],
    ['document-changed', client.onDocumentChanged, null],
  ];
  for (const [name, listen, payload] of cases) {
    const received = [];
    const unlisten = await listen(value => received.push(value));
    await emit(name, payload);
    assert.deepEqual(received, [payload]);
    await unlisten();
    await emit(name, payload);
    assert.equal(received.length, 1);
  }
});

test('browser command guard produces a useful rejection', async () => {
  delete window.__TAURI_INTERNALS__;
  await assert.rejects(client.syncDocument(null), /不在 Tauri 环境中/);
});

test('JSON null floats are displayed as unavailable instead of zero', () => {
  assert.equal(compactNumber(null), '—');
  assert.equal(compactNumber(NaN), '—');
  assert.equal(formatStat({ key: 'power', value: null, unit: 'watts' }), '—');
});
