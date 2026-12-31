// Run from metatorio-app after pnpm install:
//   node tests/document-sync-browser.cjs
//   SYNC_MODE=production SYNC_ROWS=1000,10000 node tests/document-sync-browser.cjs
//   SYNC_MODE=production SYNC_FIXTURES=small.json,large.json SYNC_OUT=result.json node tests/document-sync-browser.cjs
//   SYNC_MODE=production SYNC_FIXTURES=small.json,large.json SYNC_SEARCH=only node tests/document-sync-browser.cjs
// Generate the UTF-8 fixtures from the workspace root for N = 32 and 10000:
//   cargo run --release --locked -p metatorio-native --example document_replay -- N > fixture.json
// Set PLAYWRIGHT_MODULE if playwright is installed outside the app.
// A fixture is {document, revision, history, edits: DocumentSync[], tasks: string[]}.
// Use matching Rust replies in order, never synthesize edits for those runs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn, execFileSync } = require('node:child_process');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

const root = path.resolve(__dirname, '..');
const mode = process.env.SYNC_MODE ?? 'development';
const port = Number(process.env.UI_TEST_PORT ?? 5371);
const list = s => s?.split(',').filter(Boolean) ?? [];
const output = { mode, samples: [] };

// Isolated SvelteKit client hook. Both modes import the singleton used by
// +page.svelte. The test neither patches the built bundle nor exposes the
// store in the installed application. All documents cross the mock IPC.
async function withSite(run) {
  assert.ok(['development', 'production'].includes(mode));
  const scratch = process.env.SYNC_HOST_DIR || path.resolve(root, '../target/web-compare');
  fs.mkdirSync(scratch, {recursive: true});
  const cwd = fs.mkdtempSync(path.join(scratch, mode + '-'));
  for (const name of ['src', 'static', 'vite.config.js', 'svelte.config.js', 'package.json', 'tsconfig.json']) {
    fs.cpSync(path.join(root, name), path.join(cwd, name), { recursive: true });
  }
  fs.writeFileSync(path.join(cwd, 'src/hooks.client.ts'), [
    'import { runtime } from "$lib/runtime/store.svelte";',
    'import { tick } from "svelte";',
    'Object.assign(window, { __syncProbe: { runtime, tick } });',
  ].join('\n'), { flag: 'wx' });
  const modules = path.join(cwd, 'node_modules');
  const vite = path.join(root, 'node_modules/vite/bin/vite.js');
  fs.symlinkSync(path.join(root, 'node_modules'), modules, 'junction');
  let server;
  try {
    const opts = { cwd, windowsHide: true, stdio: ['ignore', 'ignore', 'inherit'] };
    execFileSync(process.execPath, [path.join(root, 'node_modules/@sveltejs/kit/svelte-kit.js'), 'sync'], opts);
    const production = mode === 'production';
    if (production) execFileSync(process.execPath, [vite, 'build'], opts);
    server = spawn(process.execPath, [vite, production ? 'preview' : 'dev',
      '--host', '127.0.0.1', '--port', String(port), '--strictPort'], opts);
    await withBrowser({ externalUrl: 'http://127.0.0.1:' + port }, async (browser, url) => {
      assert.equal(server.exitCode, null);
      output.chromium = browser.version();
      await run(browser, url);
    });
  } finally {
    if (server?.exitCode === null) {
      const closed = new Promise(resolve => server.once('close', resolve));
      server.kill();
      await closed;
    }
    // Remove only our own link, leaving the regular app build and all
    // installed dependencies untouched.
    fs.unlinkSync(modules);
  }
}

// This function runs in Chromium. The server owns independent state. A
// response is encoded and decoded just once, including for the full path.
function installServer({fixture, games}) {
  const ipc = window.__TAURI_INTERNALS__;
  const raw = ipc.invoke;
  const callback = ipc.transformCallback;
  const callbacks = new Map();
  ipc.transformCallback = fn => {
    const id = callback(fn);
    callbacks.set(id, fn);
    return id;
  };
  // The preview host and the sync server must address the same editor
  // projection, including IDs and row order from a Rust replay.
  const document = window.__layoutDocument;
  if (fixture?.document) document.projects = fixture.document.projects;
  const project = document.projects[0], factory = project.scopes[0];
  const rows = factory.mechanics;
  const implicit = () => fixture?.quality && project.scopes.some(({id}) => id.universe === 5);
  if (fixture?.quality) {
    rows.length = 1;
    rows[0].mechanic.modules = {modules:[],beacons:[]};
    Object.assign(project.settings, {all_accessible:false, quality_limit:null});
    const mechanism = structuredClone(rows[0].mechanic);
    mechanism.machine.quality = 'rare';
    project.scopes.push({id:{universe:5}, name:'高品质', targets:[], external_inputs:[], target_expressions:[],
      mechanics:[{id:6, enabled:false, location:{kind:'space'}, mechanic:mechanism}]});
  }
  const universeVersions = new Map(), transports = [];
  if (fixture?.secondFactory) project.scopes.push({
    ...factory, id:{factory:7}, name:'另一个地面工厂', mechanics:[], targets:[], external_inputs:[],
  });
  if (games) for (const id of [7, 9]) project.scopes.push({
    id:{universe:id}, name:'外星' + id, strict_source:true, strict_sink:false,
    external_inputs:['Electricity','Heat'].map((flow, i) => ({
      id:10 * id + i, location:i ? {kind:'planet', name:'nauvis'} : {kind:'space'}, flow, penalty:0,
    })),
    mechanics:[], targets:[], target_expressions:[],
  });
  const coal = {Entity:{id:'coal', quality:'normal'}};
  if (fixture?.natural) window.__layoutEdits.findScope(project, {universe:7}).external_inputs = [
    {id:70, location:{kind:'planet', name:'nauvis'}, flow:coal, penalty:4},
  ];
  const listeners = new Map();
  let session = fixture?.session ?? 'sync-browser';
  let versions = fixture?.context_generations ?? [[project.id, 1]];
  window.__catalogSource = () => ({session, active:project.context_id ?? 'test', installation:versions.find(([id]) => id === project.id)?.[1] ?? null});
  let inputs = fixture?.solve_generations, untouchedFactoryStamp;
  let revision = fixture?.revision ?? 0;
  const {projectHistory} = window.__layoutEdits;
  let history = fixture?.history ?? window.__layoutEdits.history;
  let patch, forced, hold, changed, response, rejectSolve = false;
  const previous = [], future = [];
  const stats = [];
  function apply(index, entry) {
    if (entry.id !== rows[index].id) throw Error('unrelated row');
    rows[index] = entry;
    patch = { kind:'row', base:revision, project:project.id, scope:factory.id, index, entry };
    revision++;
    const label = 'edit-' + revision;
    history = projectHistory(project.id, previous.length ? label : null, future.length ? label : null);
  }
  function edit(index, enabled) {
    previous.push([index, rows[index]]);
    future.length = 0;
    apply(index, {...rows[index], enabled});
  }
  function replay(i) {
    const next = fixture.edits[i];
    const { update } = next;
    if (update.kind !== 'row' || update.base !== revision ||
        update.project !== project.id || update.scope.factory !== factory.id.factory ||
        update.entry.id !== rows[update.index]?.id) throw Error('incompatible fixture at ' + i);
    ({revision, history, context_generations: versions, solve_generations: inputs, update: patch} = next);
    rows[patch.index] = patch.entry;
    return patch;
  }
  function delay(command, beforeEffects = false) {
    let start, release;
    const started = new Promise(resolve => start = resolve);
    const gate = new Promise(resolve => release = resolve);
    hold = {command, start, gate, beforeEffects};
    return {started, release, fail: () => release(new Error('sync IPC failed'))};
  }
  async function reply(command, value) {
    if (hold?.command === command) {
      const blocked = hold;
      hold = null;
      blocked.start();
      const error = await blocked.gate;
      if (error) throw error;
    }
    return value;
  }
  window.__server = {
    factorySolves: [],
    naturalReads: [],
    changeScope(edit) {
      edit(project, factory);
      patch = undefined;
      revision++;
    },
    stats, rows, edit, replay, delay, transports, notify: () => changed({payload:revision}),
    controls: fixture?.inspection_catalog,
    install: generation => versions = generation == null ? [] : [[project.id, generation]],
    emit(event, message) {
      let payload = message;
      if (event === 'solve-result') {
        const {session, ...result} = message;
        payload = {session, scope:'universe' in result ? 'universe' : 'factory', result};
      } else if (event === 'solve-error') {
        const {session, revision, project, factory, universe, context_generation, ...diagnostic} = message;
        payload = {session, revision, project, target:factory == null ? {universe} : {factory}, context_generation, diagnostic};
      }
      return listeners.get(event)({payload});
    },
    rejectNextSolve: () => rejectSolve = true,
    addTarget(base, flow) {
      factory.targets.push({id:1000 + revision, flow, amount:1});
      patch = {kind:'table', base, project:project.id, scope:factory.id,
        table:{targets:factory.targets}};
      history = projectHistory(project.id, 'add ' + flow);
      revision++;
    },
    addSupply(flow) {
      factory.external_inputs.push({id:1000 + revision, flow, penalty:0});
      patch = {kind:'table', base:revision, project:project.id, scope:factory.id,
        table:{external_inputs:factory.external_inputs}};
      revision++;
    },
    swapSibling() {
      if (implicit()) fixture.saved = project.scopes.pop();
      else project.scopes.push(fixture.saved);
      patch = undefined;
      revision++;
    },
    note() {
      patch = {kind:'revision-only', base:revision};
      revision++;
      history = projectHistory(project.id, 'session-note');
    },
    change(index, diff) {
      const entry = rows[index];
      previous.push([index, entry]);
      future.length = 0;
      apply(index, {...entry, mechanic: {...entry.mechanic, ...diff}});
    },
    restart(reset, touch = true) {
      session += '-new';
      if (touch) rows[0] = {...rows[0], enabled: !rows[0].enabled};
      if (reset) revision = 0;
      patch = undefined;
    },
    force: kind => forced = kind,
    // Simulate an external commit before either its notification or solve.
    changeStrict(strict) {
      const u = window.__layoutEdits.findScope(project, {universe:7});
      u.strict_source = strict;
      patch = undefined;
      universeVersions.set(u.id.universe, ++revision);
    },
    get session() { return session; },
    get revision() { return revision; },
    get actions() { return history.projects.find(([id]) => id === project.id)?.[1]; },
    get response() { return response; },
  };
  const expand = window.__expandRow;
  window.__expandRow = async args => {
    if (fixture?.quality) return [[{Item:{id:'iron-ore',quality:implicit() ? 'rare' : 'normal'}},-1]];
    if (!fixture) {
      const boiler = rows.length > 512 && args.mechanic === 84 && rows[83].mechanic.input === 15;
      if (boiler || args.mechanic === rows.at(-1).id) return [[{Item:{id:'steel-plate',quality:'normal'}},1]];
    }
    return expand(args);
  };
  ipc.invoke = async (command, args = {}) => {
    if (command === 'plugin:event|listen') {
      if (fixture?.lateListener && args.event === 'document-changed') {
        // An external edit finishes before this listener can receive it.
        await Promise.resolve();
        edit(0, false);
      }
      listeners.set(args.event, callbacks.get(args.handler));
      if (args.event === 'document-changed') changed = callbacks.get(args.handler);
      // Wait for the callback *inside* listener registration. Waiting for
      // init() in that callback would deadlock before the initial sync.
      if (fixture?.earlyResult && args.event === 'auto-plan-progress') {
        await listeners.get(args.event)({payload:{session, project:1, target:{factory:2}, run_id:41,
          running:true, stage:'solving', variables:10, constraints:2}});
        return args.handler;
      }
      // The layout fixture schedules an unrelated solve 100 ms after launch.
      if (args.event === 'solve-result') {
        if (fixture?.earlyResult) {
          // A valid result can arrive before the first document publication.
          await window.__server.emit(args.event, {session, revision, project:1, factory:2,
            report:{context_generation:1}, status:{status:'solved', cost:11, mechanics:[], flows:[]}});
        }
        return args.handler;
      }
    }
    if (command === 'sync_document') {
      const base = args.base;
      let update = { kind:'full', document };
      if (base === revision && forced !== 'full') update = { kind:'current', base };
      else if (patch && patch.base === base && forced !== 'full') {
        update = forced === 'bad-base' ? {...patch, base:base + 1} : patch;
      }
      const solve_generations = inputs ?? project.scopes.map(({id}) => [
        project.id, id, 'universe' in id ? universeVersions.get(id.universe) ?? 0
          : patch?.kind === 'revision-only' ? patch.base
          : patch?.scope?.universe !== undefined ? untouchedFactoryStamp : revision,
      ]);
      const value = {...window.__catalogFrame(), revision, history, dirty_projects: [], project_paths: [], offline_generations:fixture?.offline_generations
          ?? (games && !versions.length ? [[project.id,44],[8,89]] : []),
        context_generations: versions, solve_generations, update,
        implicit_quality: implicit() ? [[project.id, factory.id, 1]] : undefined};
      if (update.kind === 'full' && window.__server.controls?.length) value.inspection_catalog = window.__server.controls;
      if (forced === 'bad-catalog' && update.kind !== 'full') value.inspection_catalog = [];
      const start = performance.now();
      if (forced === 'bad-generation') value.solve_generations = [];
      if (forced === 'old-scalar' && update.kind === 'scalar') {
        const stamp = value.solve_generations.find(row => row[1].universe === update.scope.universe);
        stamp[2] = update.base;
      }
      response = JSON.stringify(value);
      const sent = performance.now();
      const copy = JSON.parse(response);
      const received = performance.now();
      stats.push({ kind:update.kind, base, encode:sent-start, decode:received-sent });
      return reply(command, copy);
    }
    if (fixture?.natural && command === 'natural_sources') {
      const {request} = args;
      if (request.session !== session || request.project !== project.id || request.revision !== revision ||
          request.context_generation !== new Map(versions).get(project.id)) throw Error('incorrect natural source frame');
      const {scope} = request;
      const local = 'factory' in scope;
      const owner = window.__layoutEdits.findScope(project, scope);
      if (!owner) throw Error('wrong natural source owner');
      const call = window.__server.naturalReads.push([{...scope}, revision, request.context_generation]);
      // Natural resources are returned even when a manual price covers one.
      return reply(command, local ? [
        {flow:{Entity:{id:'source-' + call, quality:'normal'}}, location:null},
        {flow:coal, location:null},
      ] : ['nauvis','vulcanus'].map(name => ({flow:coal, location:{kind:'planet', name}})));
    }
    if (command === 'solve_scope') {
      const local = 'factory' in args.target;
      if (local) window.__server.factorySolves.push(args.target.factory);
      if (rejectSolve) {
        rejectSolve = false;
        await reply(command, null);
        throw Error('late failure for obsolete numerical inputs');
      }
      return reply(command, {session, scope:local ? 'factory' : 'universe', result:{
        revision, project:args.project, ...args.target,
        report:{context_generation:versions[0]?.[1]},
        status:{status:'solved', cost:local ? 12 : 37, mechanics:[], flows:[]}}});
    }
    if (command === 'dispatch') {
      const { message } = args;
      const action = message.action?.action;
      // A direct command and a delayed draft both need an identity. Two
      // outstanding clicks may legitimately share the older publication.
      if (message.scope !== 'history' && message.scope !== 'application' && action?.solve !== 'recompute') {
        const guard = args.expected;
        if (!guard || guard.project !== message.action.project || guard.session !== session
            || !Number.isSafeInteger(guard.revision) || guard.revision > revision
            || !Number.isSafeInteger(guard.context_generation))
          throw Error('desktop write omitted the original scope guard: ' + JSON.stringify(args));
      }
      const list = action?.['mechanic-list'];
      const universe = message.scope === 'edit' ? message.action.target.universe : undefined;
      if (games && universe != null) {
        const u = window.__layoutEdits.findScope(project, message.action.target);
        const move = action['external-input']?.reorder;
        const price = action['external-input']?.['set-penalty'];
        const cargo = action['add-mechanic'];
        const receipt = {revision, history, changed:false, commands:[], created:{mechanics:[]}};
        const solution = cost => ({session, revision, project:1, universe,
          report:{context_generation:versions[0]?.[1]},
          status:{status:'solved', cost, mechanics:[], flows:[]}});
        if (action.solve === 'auto-plan') {
          if (message.scope !== 'edit' || args.expected?.revision !== revision ||
              args.expected.session !== session || args.expected.context_generation !== versions[0][1])
            throw Error('plan omitted its edit guard');
          if (rejectSolve) {
            rejectSolve = false;
            await reply(command, null);
            const {location, flow} = u.external_inputs[0];
            throw {code:'auto-plan-not-solved', message:'找不到跨星球供给', no_provider:[], no_consumer:[], flows:[],
              located_no_provider:[{location, flow}]};
          }
          const result = solution(91);
          if (hold?.beforeEffects) await reply(command, null);
          await window.__server.emit('solve-result', result);
          return reply(command, receipt);
        }
        if (patch?.scope?.universe === undefined) untouchedFactoryStamp = revision;
        if (price) {
          const index = u.external_inputs.findIndex(row => row.id === price.input);
          if (index < 0) throw Error('removed input');
          u.external_inputs[index].penalty = price.penalty;
          patch = { kind:'scalar', base:revision, project:project.id, scope:u.id,
            cell:{kind:'penalty',index,id:price.input}, value:price.penalty };
        } else if (move) {
          const i = u.external_inputs.findIndex(row => row.id === move.input);
          if (i < 0) throw Error('removed input');
          u.external_inputs.splice(move.position, 0, ...u.external_inputs.splice(i, 1));
          patch = {kind:'table', base:revision, project:project.id, scope:u.id,
            table:{external_inputs:u.external_inputs}};
        } else if (action['set-strict-source']) {
          const {strict} = action['set-strict-source'];
          if (strict === u.strict_source) return receipt;
          u.strict_source = strict;
        } else if (cargo) {
          transports.push(JSON.parse(JSON.stringify({message, expected:args.expected})));
          if (args.expected.revision !== revision) {
            await reply(command, null);
            throw {code:'stale-edit', message:'文档已更新'};
          }
          const {location, mechanic:{kind:type, fields}} = cargo;
          const item = fields.find(f => f.select?.role === 'item').select.value;
          const id = 700 + transports.length;
          receipt.created.mechanics.push(id);
          u.mechanics.push({id, enabled:true, location, mechanic:{type, item}});
        } else throw Error('unexpected edit ' + JSON.stringify(message));
        if (!price && !move) patch = undefined;
        receipt.revision = ++revision;
        receipt.changed = true;
        if (!move) universeVersions.set(universe, revision);
        const result = solution(73);
        await reply(command, null);
        if (!move) await window.__server.emit('solve-result', result);
        return receipt;
      }
      if (message.scope === 'history') {
        const cursor = args.expected;
        if (!cursor || Object.keys(cursor).sort().join() !== 'revision,session')
          throw Error('history needs the displayed workspace cursor');
        if (cursor.session !== session || cursor.revision !== revision)
          throw {code:'stale-edit', message:'history has changed'};
        if (message.action.project !== project.id || !['undo','redo'].includes(action))
          throw Error('row history must target the selected project');
        const undo = action === 'undo';
        const [index, entry] = (undo ? previous : future).pop();
        (undo ? future : previous).push([index, rows[index]]);
        apply(index, entry);
      } else if (list?.['set-enabled']) {
        const { mechanic, enabled } = list['set-enabled'];
        edit(rows.findIndex(m => m.id === mechanic), enabled);
      } else if (list?.reorder) {
        const {mechanic, position} = list.reorder;
        rows.splice(position, 0, ...rows.splice(rows.findIndex(m => m.id === mechanic), 1));
        revision++;
        patch = undefined;
      } else if (!action?.solve) throw Error('unexpected dispatch ' + JSON.stringify(message));
      const receipt = await reply(command, structuredClone({ revision, history, changed:!action?.solve, commands:[], created:{} }));
      // The host refreshes the stack head if another edit committed during effects.
      if (message.scope === 'history' && receipt.revision !== revision)
        return {...receipt, revision, history:structuredClone(history)};
      return receipt;
    }
    if (command === 'mechanic_preview_batch') {
      const request = args.request;
      if (request.project !== project.id || request.revision !== revision || request.session !== session ||
          request.context_generation !== (new Map(versions).get(project.id) ?? null))
        throw Error('incorrect preview frame');
      return reply(command, await raw(command, args));
    }
    return raw(command, args);
  };
}

async function open(browser, url, n, fixture = null, games = false) {
  const page = await browser.newPage({viewport:{width:1416,height:911}});
  const errors = [];
  page.on('pageerror', e => { errors.push(String(e)); console.error(e.message); });
  await seed(page, fixture?.document ? 0 : n);
  await page.addInitScript(installServer, {fixture, games});
  await page.goto(url);
  await page.waitForFunction(() => window.__syncProbe?.runtime.ready);
  await page.locator('.mech-card').first().waitFor();
  await page.evaluate(async () => {
    await window.__syncProbe.tick();
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  assert.equal(await page.locator('[data-mechanic-row]').count(), n);
  return {page, async close() { await page.close(); assert.deepEqual(errors, []); }};
}

async function ungroup(page) {
  await page.getByRole('button', {name:'更多机制操作', exact:true}).click();
  await page.getByRole('button', {name:'配方合并'}).click();
  await page.locator('.menu-catcher').click({position:{x:2,y:2}});
  await waitFor(async () => await page.locator('.mech-group').count() === 0);
}

// Public commands and document-changed may race. No test writes to the store.
async function regressions(browser, url) {
  const {page, close} = await open(browser, url, 96);
  const state = await page.evaluate(async () => {
    const {runtime:r, tick} = window.__syncProbe, s = window.__server;
    const rows = () => r.selectedScope.mechanics;
    const before = rows(), unaffected = document.querySelector('[data-mechanic-row="2"]');
    const first = document.querySelector('[data-mechanic-id="1"]');
    const start = s.stats.length;
    s.force('bad-base');
    s.edit(0, false);
    await r.refresh();
    s.force(null);
    await tick();
    const retry = s.stats.slice(start).map(m => [m.kind,m.base]);
    const identity = [rows()[1] === before[1], rows()[0] !== before[0], before[0].enabled,
      unaffected === document.querySelector('[data-mechanic-row="2"]'), first.classList.contains('off')];
    await r.undo();
    const undo = [rows()[0].enabled, r.activeHistory?.redo != null];
    await r.redo();
    const redo = [!rows()[0].enabled, r.activeHistory?.undo != null];
    const pending = s.delay('dispatch');
    const commands = r.mechanicCommands({project:1, target:{factory:2}});
    const older = commands.setMechanicEnabled(2, false);
    // A rejected command never reaches the delayed response. Surface the
    // rejection instead of waiting for a signal that can no longer arrive.
    await Promise.race([pending.started, older.then(() => {throw Error('expected a delayed edit');})]);
    await commands.setMechanicEnabled(3, false);
    const latest = r.activeHistory?.undo;
    pending.release();
    await older;
    const ack = [r.revision === s.revision, latest === r.activeHistory?.undo,
      latest === s.actions?.undo, !r.busy, !rows()[1].enabled, !rows()[2].enabled];
    const slow = s.delay('sync_document');
    s.edit(3, false);
    const updating = r.refresh();
    await slow.started;
    s.edit(4, false);
    s.notify();
    slow.release();
    await updating;
    await tick();
    const external = [r.revision === s.revision, !rows()[3].enabled, !rows()[4].enabled,
      rows()[0] !== before[0], rows().at(-1) === before.at(-1)];
    const doc = r.document, cursor = s.revision, mark = s.stats.length;
    const owner = {project:1, target:{factory:2}}, solve = r.analysisVersion(owner);
    s.note();
    await r.refresh();
    const note = [r.document === doc, r.revision === s.revision,
      r.activeHistory?.undo === 'session-note', r.captureEdit(1).revision === cursor + 1,
      solve != null && r.analysisVersion(owner) === solve,
      s.stats[mark]?.kind === 'revision-only', s.stats[mark]?.base === cursor,
      !s.stats.slice(mark).some(request => request.kind === 'full')];
    return {retry, identity, undo, redo, ack, external, note};
  });
  assert.deepEqual(state.retry, [['row',0],['full',null]]);
  for (const [key, values] of Object.entries(state)) {
    if (key !== 'retry') assert.ok(values.every(Boolean), key + ': ' + JSON.stringify(values));
  }
  const toggle = page.locator('.mech-group-toggle').first();
  await toggle.click();
  assert.match(await toggle.textContent(), /10\/12 启用/);
  await page.evaluate(async () => {
    window.__server.edit(0, true);
    await window.__syncProbe.runtime.refresh();
  });
  assert.match(await toggle.textContent(), /11\/12 启用/);
  await toggle.click();
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  const panel = page.getByRole('region',{name:'机制流筛选'});
  await panel.getByRole('button',{name:'选择产出对象',exact:true}).click();
  await panel.getByRole('textbox',{name:'搜索筛选对象'}).fill('钢材');
  await panel.locator('.flow-option').getByText('钢材',{exact:true}).click();
  const rows = page.locator('[data-mechanic-row]');
  await waitFor(async () => await rows.count() === 1);
  assert.equal(await rows.first().getAttribute('data-mechanic-row'), '96');
  assert.equal(await rows.locator('.drag-handle').count(), 0);
  // A hidden boiler changes externally. Its remounted editor and a second
  // change while the editor is pinned must both see the latest inputs.
  const temperature = value => page.evaluate(async n => {
    window.__server.change(3, {input:n});
    await window.__syncProbe.runtime.refresh();
  }, value);
  await temperature(35);
  await panel.getByRole('button',{name:'清除筛选',exact:true}).click();
  await waitFor(async () => await rows.count() === 96);
  await ungroup(page);
  assert.ok(await page.locator('.row-placeholder').count() > 50, 'virtual rows remain lazy');
  await page.locator('[data-mechanic-id="4"] .settings-button').click();
  const field = page.getByRole('dialog',{name:'锅炉设置'}).getByLabel('温度',{exact:true});
  assert.equal(await field.inputValue(), '35');
  await temperature(65);
  assert.equal(await field.inputValue(), '65');
  await page.keyboard.press('Escape');
  // The actual keyboard action swaps adjacent groups and dispatches a write.
  await rows.first().focus();
  await page.keyboard.press('Space');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Space');
  await waitFor(() => page.evaluate(() => window.__server.rows[0].id === 2 && !window.__syncProbe.runtime.busy));
  assert.equal(await rows.first().getAttribute('data-mechanic-row'), '2');
  // A pointer drag creates a shadow item. Verify the placeholder continues
  // to render the original entry and releasing it preserves all identities.
  await rows.first().locator('.drag-handle').hover();
  const box = await rows.first().locator('.drag-handle').boundingBox();
  const second = await rows.nth(1).boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2, second.y + second.height / 2, {steps:12});
  // The action samples the pointer asynchronously. Releasing it immediately
  // can end a drag before its first observation on a busy machine.
  await waitFor(() => page.evaluate(() =>
    document.querySelector('.mech-list [data-mechanic-row]')?.dataset.mechanicRow === '1'
      && !!document.querySelector('#dnd-action-dragged-el')));
  await page.mouse.up();
  await waitFor(() => page.evaluate(() => window.__server.rows[0].id === 1 && !window.__syncProbe.runtime.busy));
  await waitFor(async () => await rows.count() === 96);
  const dom = await rows.evaluateAll(nodes => nodes.map(n => Number(n.dataset.mechanicRow)));
  assert.deepEqual(dom, await page.evaluate(() => window.__server.rows.map(r => r.id)));
  assert.equal(new Set(dom).size, 96);
  const restarted = await page.evaluate(async () => {
    const r = window.__syncProbe.runtime, s = window.__server;
    const old = r.captureEdit(1), before = r.selectedScope.mechanics[0].enabled;
    const count = s.stats.length;
    s.restart(false);
    await r.refresh();
    const changed = r.selectedScope.mechanics[0].enabled !== before;
    const fresh = r.captureEdit(1);
    const replies = s.stats.slice(count).map(m => m.kind);
    s.restart(true);
    await r.refresh();
    return {replies, changed, session: old.session !== fresh.session, sameRevision: old.revision === fresh.revision,
      reset: r.revision === 0 && r.selectedScope.mechanics[0].enabled === before};
  });
  const rejected = await page.evaluate(async () => {
    const r = window.__syncProbe.runtime, s = window.__server;
    const before = r.document, revision = r.captureEdit(1).revision, undo = r.activeHistory?.undo;
    s.edit(0, !s.rows[0].enabled);
    s.force('bad-generation');
    const failed = await r.refresh().then(() => false, () => true);
    const safe = before === r.document && r.captureEdit(1).revision === revision && undo === r.activeHistory?.undo;
    s.force(null);
    await r.refresh();
    return [failed, safe, r.captureEdit(1).revision === revision + 1, before !== r.document];
  });
  assert.deepEqual(rejected, [true, true, true, true]);
  // A failed older request cannot consume a newer document event.
  // The retry still addresses the last *accepted* revision.
  const recovered = await page.evaluate(async () => {
    const r = window.__syncProbe.runtime, s = window.__server;
    const base = r.captureEdit(1).revision, before = r.selectedScope;
    const begin = s.stats.length;
    const old = s.delay('sync_document');
    s.addTarget(base, 'Electricity');
    const refreshing = r.refresh();
    await old.started;
    s.addTarget(base, 'Heat');
    s.notify();
    old.fail();
    await refreshing;
    const merged = r.selectedScope;
    const calls = s.stats.slice(begin).map(m => [m.kind, m.base - base]);
    const live = s.delay('sync_document');
    const pending = r.refresh();
    await live.started;
    live.fail();
    const failed = await pending.then(() => false, () => true);
    return {calls, failed, kept:r.selectedScope === merged && merged.mechanics === before.mechanics,
      added:merged.targets.slice(before.targets.length).map(x => x.flow),
      revision:r.captureEdit(1).revision - base, history:r.activeHistory?.undo};
  });
  assert.deepEqual(recovered, {
    calls:[['table',0],['table',0]], failed:true, kept:true,
    added:['Electricity','Heat'], revision:2, history:'add Heat',
  });
  assert.deepEqual(restarted, {replies:['current','full'], changed:true, session:true, sameRevision:true, reset:true});
  await close();
  console.log(mode, 'document sync, races, history, identity, filtering and drag passed');
}

async function lateSubscription(browser, url) {
  const control = {field:'demo.view@1', label:'显示', default_json:'true', editor:'toggle'};
  const {page, close} = await open(browser, url, 4, {lateListener:true, inspection_catalog:[control]});
  assert.deepEqual(await page.evaluate(() => {
    const {runtime:r} = window.__syncProbe;
    return [r.captureEdit(1).revision, r.selectedScope.mechanics[0].enabled, r.activeHistory?.undo != null];
  }), [1, false, true]);
  assert.deepEqual(await page.evaluate(() => window.__syncProbe.runtime.inspectionCatalog), [control]);
  await catalogPublication(page);
  await close();
}

async function catalogPublication(page) {
  const checks = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const initial = r.inspectionCatalog, kept = [];
    const refresh = async () => {
      await r.refresh();
      kept.push([s.stats.at(-1).kind, r.inspectionCatalog === initial]);
    };
    await refresh();
    s.edit(1, false);
    await refresh();
    s.addTarget(s.revision, 'Heat');
    await refresh();
    s.note();
    await refresh();

    // Neither a superseded full frame nor a failed full retry can publish
    // the controls of a session the editor has not accepted.
    const slow = s.delay('sync_document');
    s.force('full');
    const old = r.refresh();
    await slow.started;
    s.force(null);
    const current = r.refresh();
    slow.release();
    await Promise.all([old, current]);
    const stayed = r.inspectionCatalog === initial;
    const session = r.captureEdit(1).session;
    s.controls = [{...s.controls[0], field:'demo.view@2', default_json:'false'}];
    s.restart(false, false);
    s.force('bad-generation');
    const failed = await r.refresh().then(() => false, () => true);
    const safe = r.captureEdit(1).session === session && r.inspectionCatalog === initial;
    s.force(null);
    const offset = s.stats.length;
    await r.refresh();
    const installed = r.inspectionCatalog[0]?.field;
    const restart = s.stats.slice(offset).map(row => row.kind);

    s.force('bad-catalog');
    const mark = s.stats.length;
    await r.refresh();
    const malformed = s.stats.slice(mark).map(row => row.kind);
    const stillInstalled = r.inspectionCatalog[0]?.field;
    s.force(null);
    s.controls = [];
    s.restart(false, false);
    await r.refresh();
    return {kept, stayed, failed, safe, restart, installed, malformed, stillInstalled, empty:r.inspectionCatalog};
  });
  assert.deepEqual(checks, {
    kept:[['current',true],['row',true],['table',true],['revision-only',true]],
    stayed:true, failed:true, safe:true, restart:['current','full'], installed:'demo.view@2',
    malformed:['current','full'], stillInstalled:'demo.view@2', empty:[],
  });
}

async function factoryRaces(browser, url) {
  const {page, close} = await open(browser, url, 8, {secondFactory:true}, true);
  const checks = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const publish = async (event, fields) => {
      await s.emit(event, {session:s.session, revision:s.revision, project:1, ...fields});
      await r.refresh();
    };
    const fail = factory => publish('solve-error', {factory, context_generation:1, code:'solver',
      message:'求解中止', no_provider:[], no_consumer:[], flows:[]});
    const start = async () => {
      const gate = s.delay('solve_scope');
      const sent = r.recompute().then(() => true, () => false);
      await Promise.race([gate.started, sent.then(() => {throw Error('expected held recompute');})]);
      return () => { gate.release(); return sent; };
    };
    // Another operation publishes a stamped failure ahead of the delayed read.
    // The selected B already has a result and won't start another request.
    await publish('solve-result', {factory:7, report:{context_generation:1},
      status:{status:'solved', cost:13, mechanics:[], flows:[]}});
    const finishA = await start();
    await r.selectScope({project:1,target:{factory:7}});
    await fail(2);
    const other = [await finishA(), r.solve?.status.cost, r.solveError, r.isSolvingCurrent];
    const mark = s.factorySolves.length;
    await r.selectScope({project:1,target:{factory:2}});
    await new Promise(resolve => setTimeout(resolve,0));
    const retry = [s.factorySolves.slice(mark), r.isSolvingCurrent];

    // An unrelated error while B is selected cannot retire pending A.
    const first = await start();
    const checkpoint = s.factorySolves.length;
    await r.selectScope({project:1,target:{factory:7}});
    await fail(7);
    await r.selectScope({project:1,target:{factory:2}});
    const returned = [r.isSolvingCurrent, s.factorySolves.length === checkpoint];
    const second = await start();
    await first();
    const queued = r.isSolvingCurrent;
    await second();
    const finished = !r.isSolvingCurrent;

    // A replaced session may use the same IDs, revision and game generation.
    const retired = await start();
    s.restart(false, false);
    await r.refresh();
    const fresh = await start();
    await retired();
    const restarted = [r.solve === null, r.isSolvingCurrent];
    s.install(3);
    await r.refresh();
    const cleared = !r.isSolvingCurrent;
    await fresh();
    return {other, retry, returned, queued, finished, restarted, cleared};
  });
  assert.deepEqual(checks,{other:[true,13,null,false], retry:[[2],false],
    returned:[true,true], queued:true, finished:true, restarted:[true,true], cleared:true});
  await close();
}

async function naturalSources(browser, url) {
  const {page, close} = await open(browser, url, 4, {natural:true, secondFactory:true}, true);
  const result = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const reads = s.naturalReads, mark = reads.length;
    const settle = () => new Promise(requestAnimationFrame);
    const includes = id => r.implicitSources.some(({flow}) => flow.Entity.id === id);
    const current = () => !r.sourcesPending && !r.sourceError && includes('source-' + reads.length);
    async function publish(change) {
      if (change) s.changeScope(change);
      await r.refresh();
      await settle();
    }
    await publish((p, f) => {
      p.settings.mining_productivity = 0.5;
      f.overrides = [{field:'ignore_surface_conditions',value:true}];
      p.scopes[1].settings = {...f.settings, surface:'mod:other-site'};
    });
    const retained = current() && includes('coal');

    // A direct table reply hides coal immediately without fetching another list.
    s.addSupply({Entity:{id:'coal', quality:'normal'}});
    await publish();
    const overlay = [s.stats.at(-1).kind, r.selectedScope.external_inputs.at(-1).flow.Entity.id,
      r.implicitSources.length, current(), reads.length - mark];
    const delayed = s.delay('natural_sources');
    await publish((_, f) => f.settings.surface = 'mod:custom');
    if (reads.length === mark) throw Error('a custom surface must refresh the selected source list');
    const loading = r.sourcesPending && !r.implicitSources.length;
    // A simultaneous site and catalog replacement needs just one read.
    s.install(2);
    await publish((_, f) => f.settings.surface = 'space-platform');
    delayed.release();
    await settle();
    const lateIgnored = current() && r.implicitSources.length === 1;
    s.install(3);
    await publish(); // same site, same catalog ID and document revision
    const reinstalled = current();
    s.restart(false, false);
    await publish(); // same IDs in a new workspace
    return {retained, overlay, loading, lateIgnored, reinstalled, restarted:current(), calls:reads.slice(mark)};
  });
  assert.deepEqual(result, {retained:true, overlay:['table','coal',1,true,0],
    loading:true, lateIgnored:true, reinstalled:true, restarted:true,
    calls:[[{factory:2},3,1],[{factory:2},4,2],[{factory:2},4,3],[{factory:2},4,3]]});

  // The host edits and undoes before the next publication. Even though the
  // client sees the same environment and rows, its in-flight stamp has expired.
  const merged = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const mark = s.naturalReads.length, start = s.stats.length, base = s.revision;
    const stale = s.delay('natural_sources');
    r.clearMechanicFlowCache();
    await new Promise(requestAnimationFrame);
    if (!r.sourcesPending || s.naturalReads.length !== mark + 1) throw Error('missing delayed source request');
    const enabled = s.rows[0].enabled;
    s.edit(0, !enabled);
    await window.__TAURI_INTERNALS__.invoke('dispatch', {
      expected:{revision:s.revision, session:s.session}, message:{scope:'history', action:{project:1, action:'undo'}},
    });
    await r.refresh();
    stale.fail();
    await new Promise(requestAnimationFrame);
    return {frames:s.stats.slice(start).map(x => x.kind), stamps:s.naturalReads.slice(mark).map(([,v]) => v - base),
      restored:r.selectedScope.mechanics[0].enabled === enabled, pending:r.sourcesPending,
      error:!!r.sourceError, current:r.implicitSources[0]?.flow.Entity.id === 'source-' + s.naturalReads.length};
  });
  assert.deepEqual(merged, {frames:['full'], stamps:[0,2],
    restored:true, pending:false, error:false, current:true});

  // Matching IDs do not make factory and universe responses interchangeable.
  // Pricing coal on Nauvis leaves the same flow on Vulcanus available for free.
  const switched = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const mark = s.naturalReads.length;
    const old = s.delay('natural_sources');
    await r.selectScope({project:1,target:{factory:7}});
    await new Promise(requestAnimationFrame);
    await r.selectScope({project:1,target:{universe:7}});
    await new Promise(requestAnimationFrame);
    old.release();
    await new Promise(requestAnimationFrame);
    return {owners:s.naturalReads.slice(mark).map(([scope]) => scope), sources:r.implicitSources,
      pending:r.sourcesPending, error:!!r.sourceError};
  });
  assert.deepEqual(switched, {owners:[{factory:7},{universe:7}], pending:false, error:false,
    sources:[{flow:{Entity:{id:'coal',quality:'normal'}}, location:{kind:'planet', name:'vulcanus'}}]});
  await close();
}

async function gameRaces(browser, url) {
  const {page, close} = await open(browser, url, 8, null, true);
  const state = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const revision = s.revision, before = r.document;
    const publish = async (event, payload) => {
      await s.emit(event, {session:s.session, revision, project:1, ...payload});
      await r.refresh();
    };
    const factory = (gen, cost) => publish('solve-result', {
      factory:2, report:{context_generation:gen}, status:{status: 'solved', cost, mechanics:[], flows:[]},
    });
    const universe = (gen, cost) => publish('solve-result', {
      universe:7, report:{context_generation:gen}, status:{status:'solved', cost, mechanics:[], flows:[]},
    });
    await factory(1, 11);
    await universe(1, 21);
    const initial = r.solve?.status.cost;
    // The old event's sync reply has also been delayed. A newer refresh
    // must invalidate it without replacing the unchanged document.
    const slow = s.delay('sync_document');
    const old = factory(1, 99);
    await slow.started;
    s.install(3);
    const current = r.refresh();
    slow.release();
    await Promise.all([current, old]);
    const cleared = r.solve === null;
    // A read may reject even later than the error event.
    s.rejectNextSolve();
    const rejected = s.delay('solve_scope');
    const recompute = r.recompute().then(() => false, () => true);
    await rejected.started;
    await factory(3, 13);
    await factory(1, 91);
    const failure = {factory:2, code:'solver', no_provider:[], no_consumer:[], flows:[]};
    await publish('solve-error', {...failure, context_generation:1, message:'stale'});
    await publish('solve-error', {...failure, message:'old unavailable game'});
    rejected.release();
    const failed = await recompute;
    const fresh = [r.solve?.status.cost, r.solveError, failed];
    await universe(1, 92);
    await r.selectScope({project:1,target:{universe:7}});
    // A stale cached universe would prevent the first fresh solve.
    await new Promise(resolve => setTimeout(resolve, 0));
    const automatic = r.solve?.status.cost;
    await universe(3, 23);
    await publish('solve-error', {universe:7, context_generation:1, message:'stale'});
    await publish('solve-error', {universe:7, message:'old unavailable game'});
    const latest = [r.solve?.status.cost, r.solveError];
    const held = s.delay('solve_scope');
    const pending = r.recompute();
    await held.started;
    s.install(null);
    await r.refresh();
    held.release();
    await pending;
    await universe(3, 93);
    // Offline edit versions are not valid numerical result versions.
    await universe(44, 944);
    const offline = [r.captureEdit(1).context_generation, r.captureEdit(8).context_generation];
    const removed = r.solve === null;
    // The first request after removal can itself lazily load a pinned game.
    // Its response is the first notification of generation 4.
    s.install(4);
    await r.recompute();
    const loaded = [r.solve?.report.context_generation, r.solve?.status.cost];
    return {initial, cleared, fresh, automatic, latest, removed, loaded, offline,
      idle:!r.isSolvingCurrent, unchanged:r.document === before && revision === r.revision};
  });
  assert.deepEqual(state, {initial:11, cleared:true, fresh:[13,null,true], automatic:37,
    latest:[23,null], removed:true, loaded:[4,37], offline:[44,89], idle:true, unchanged:true});
  const swapped = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const owner = r.settingsOwner, prototype = r.prototypeKey, node = r.flowRevision;
    await r.ensureAccessibility();
    const previous = r.accessibility;
    const version = r.analysisVersion({project:1, target:{universe:7}});
    const slow = s.delay('sync_document');
    const result = s.emit('solve-result', {session:s.session, revision:s.revision, project:1, universe:7,
      report:{context_generation:4}, status:{status:'solved', cost:999, mechanics:[], flows:[]}});
    await slow.started;
    // Keep every visible input and ID equal. The only change is the world.
    s.restart(false, false);
    const current = r.refresh();
    slow.release();
    await Promise.all([current, result]);
    await r.ensureAccessibility();
    const access = r.accessibility;
    return [r.solve === null, !r.isSolvingCurrent, owner !== r.settingsOwner,
      prototype !== r.prototypeKey, node !== r.flowRevision, previous != null && access != null && previous !== access,
      version !== r.analysisVersion({project:1, target:{universe:7}})];
  });
  assert.deepEqual(swapped, [true,true,true,true,true,true,true]);
  const history = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const stale = async action => {
      const revision = s.revision;
      const code = await r[action]().then(() => 'accepted', e => e.code);
      return code === 'stale-edit' && !r.busy && revision === s.revision &&
        r.captureEdit(1).revision === revision && r.activeHistory?.undo === s.actions?.undo;
    };
    s.edit(0, !s.rows[0].enabled);
    await r.refresh();
    // Another client pushes its own step but the change event has not arrived.
    s.edit(1, !s.rows[1].enabled);
    const refused = await stale('undo');
    if (!refused) throw Error('a stale undo was accepted or failed to refresh');
    const shown = r.activeHistory?.undo, revision = s.revision;
    const sync = s.delay('sync_document');
    const undo = r.undo();
    await sync.started;
    // The receipt may precede the visible document. Keep its cursor and
    // label paired until the matching publication arrives.
    const paired = r.activeHistory?.undo === shown && r.captureEdit(1).revision === revision;
    sync.release();
    await undo;
    // Following the affected factory may enqueue a background recompute.
    // Wait for redo to be actionable before racing the workspace switch.
    for (let frame = 0; r.busy && frame < 120; ++frame) {
      await new Promise(requestAnimationFrame);
    }
    if (r.busy || !r.activeHistory?.redo) throw Error('redo unavailable after a completed undo');
    const session = r.captureEdit(1).session;
    s.restart(false, false);
    const replaced = await stale('redo') && session !== r.captureEdit(1).session;
    if (!replaced) throw Error('a redo crossed workspaces or failed to refresh');
    // A valid redo is committed. A further edit and selection supersede its
    // focus before the reply comes back.
    const ack = s.delay('dispatch');
    const redo = r.redo();
    await ack.started;
    s.edit(2, !s.rows[2].enabled);
    await r.refresh();
    await r.selectScope({project:1,target:{universe:9}});
    ack.release();
    await redo;
    return {refused, paired, replaced, latest:r.activeHistory?.undo === s.actions?.undo,
      focus:r.selectedTarget?.universe};
  });
  assert.deepEqual(history, {refused:true, paired:true, replaced:true, latest:true, focus:9});
  await close();
  console.log(mode, 'late solve, error, cache, reinstall and removal at one revision passed');
}

// Matching project, factory, context and revision do not identify a workspace.
async function workspaceEvents(browser, url) {
  const {page, close} = await open(browser, url, 4, {earlyResult:true}, true);
  const state = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const previous = s.session, initial = [r.solve?.status.cost, r.autoPlanProgress?.run_id];
    const event = (name, session, payload) => s.emit(name, {session, project:1, revision:s.revision, ...payload});
    const progress = (session, run_id, running) => event('auto-plan-progress', session, {
      target:{factory:2}, run_id, running, stage:'solving', variables:10, constraints:2,
    });
    const report = {context_generation:1};
    const result = cost => ({cost, mechanics:[], flows:[]});
    const factory = (session, cost) => event('solve-result', session, {factory:2, report, status:{status: 'solved', ...result(cost)}});
    const universe = (session, cost, revision = s.revision) => event('solve-result', session, {
      universe:7, revision, report, status:{status:'solved', ...result(cost)},
    });
    s.restart(false, false);
    await r.refresh();
    const current = s.session;
    const cleared = !r.autoPlanning && r.solve === null && r.captureEdit(1).session === current;
    await factory(current, 12);
    await progress(current, 1, true);
    // The old results arrive *after* the replacement and its first fresh solve.
    await factory(previous, 92);
    await event('solve-error', previous, {factory:2, ...report, code:'solver', message:'old failure',
      no_provider:[], no_consumer:[], flows:[]});
    await progress(previous, 41, false);
    const live = [r.solve?.status.cost, r.solveError, r.autoPlanProgress?.run_id];
    await progress(current, 1, false);
    await progress(previous, 42, true);
    const stopped = !r.autoPlanning;

    await universe(current, 23);
    await universe(previous, 93);
    await r.selectScope({project:1,target:{universe:7}});
    const cached = r.solve?.status.cost;
    await universe(previous, 94, s.revision + 500);
    await event('solve-error', previous, {universe:7, ...report, message:'old failure'});
    const active = [r.solve?.status.cost, r.solveError, r.revision === s.revision];

    // New-session events can precede the document notification. A progress
    // probe may already be reading a frame older than the final solution.
    const externalWrite = strict => s.changeStrict(strict);
    s.restart(false, false);
    s.force('full');
    const held = s.delay('sync_document');
    const loading = progress(s.session, 2, true);
    await held.started;
    await externalWrite(false);
    const solved = universe(s.session, 24);
    held.release();
    await Promise.all([loading, solved]);
    s.force(null);
    const cursor = r.captureEdit(1);
    const early = [r.solve?.status.cost, cursor.session === s.session, cursor.revision === s.revision];

    // A direct read must not publish old inputs while the event's newer
    // revision is still waiting for its matching document.
    const previousRead = s.delay('solve_scope');
    const read = r.recompute();
    await previousRead.started;
    await externalWrite(true);
    const sync = s.delay('sync_document');
    const updated = universe(s.session, 25);
    await sync.started;
    previousRead.release();
    await new Promise(requestAnimationFrame);
    const pending = r.solve?.status.cost;
    sync.release();
    await Promise.all([read, updated]);
    const latest = r.solve?.status.cost;
    return {initial, cleared, live, stopped, cached, active, early, pending, latest};
  });
  assert.deepEqual(state, {initial:[11, 41], cleared:true, live:[12, null, 1], stopped:true,
    cached:23, active:[23, null, true], early:[24, true, true], pending:24, latest:25});
  await close();
}

async function scalarEdits(browser, url) {
  const {page, close} = await open(browser, url, 8, null, true);
  const result = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const price = penalty => r.setExternalInputPenalty(71, penalty, {project:1, target:{universe:7}});
    await r.selectScope({project:1,target:{universe:7}});
    const before = r.document.projects[0], old = r.selectedScope;
    const wait = s.delay('solve_scope');
    const pending = r.recompute();
    await wait.started;
    const start = s.stats.length;
    await price(3);
    wait.release();
    await pending;
    const now = r.document.projects[0], current = r.selectedScope;
    const first = [current.external_inputs[1].penalty, old.external_inputs[1].penalty,
      current.external_inputs[0] === old.external_inputs[0], current.mechanics === old.mechanics,
      now.scopes[0] === before.scopes[0], now.scopes[2] === before.scopes[2],
      r.solve?.status.cost, r.isSolvingCurrent];
    // A valid row with an obsolete numerical stamp still requires a full copy.
    s.force('old-scalar');
    await price(5);
    return {first, last:r.selectedScope.external_inputs[1].penalty,
      replies:s.stats.slice(start).map(x => x.kind)};
  });
  assert.deepEqual(result, {first:[3,0,true,true,true,true,73,false], last:5,
    replies:['scalar','current','scalar','full','current']});
  const reads = await page.evaluate(async () => {
    const { runtime:r } = window.__syncProbe, s = window.__server;
    const { id, settings:{milestones:list} } = r.projectDefaults;
    // Observe the client's access and natural-source keys, independently of IPC encoding.
    const stringify = JSON.stringify;
    let keys = 0;
    JSON.stringify = (value, ...args) => {
      if (Array.isArray(value) && value[0] === id &&
          value.some(part => part === list || part?.milestones === list)) keys++;
      return stringify(value, ...args);
    };
    try {
      s.force(null);
      const start = s.stats.length;
      await r.setExternalInputPenalty(71, 7, {project:1, target:{universe:7}});
      s.edit(0, !s.rows[0].enabled);
      await r.refresh();
      s.addTarget(s.revision, 'Heat');
      await r.refresh();
      const partial = keys;
      // A full receipt can really change the project policy. It must still
      // compare settings and invalidate the derived productivity view.
      const calls = window.__layoutCalls.length;
      window.__layoutDocument.projects[0].settings.ignore_productivity = true;
      s.force('full');
      s.edit(1, !s.rows[1].enabled);
      await r.refresh();
      return {partial, compared:keys > partial,
        refreshed:window.__layoutCalls.slice(calls).some(c => c.command === 'productivity'),
        replies:s.stats.slice(start).map(m => m.kind)};
    } finally {
      JSON.stringify = stringify;
    }
  });
  assert.deepEqual(reads, {partial:0, compared:true, refreshed:true,
    replies:['scalar','current','row','table','full']});
  await close();
}

async function universePlanning(browser, url) {
  const {page, close} = await open(browser, url, 8, null, true);
  const results = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const owner = {project:1, target:{universe:7}};
    const start = async (reject, beforeEffects = false) => {
      if (reject) s.rejectNextSolve();
      const gate = s.delay('dispatch', beforeEffects);
      const task = r.autoPlan(owner).then(() => true, () => false);
      await Promise.race([gate.started, task.then(() => { throw Error('missing guarded plan'); })]);
      return () => { gate.release(); return task; };
    };
    await r.selectScope({project:1,target:{universe:7}});
    await r.recompute();
    const failure = await start(true);
    await failure();
    const cause = [r.solveError, r.solveDiagnostic?.located_no_provider,
      r.lastError, r.autoPlanning];

    const save = await start(false);
    await s.emit('command-error', ['自动保存失败']);
    await save();
    const persisted = [r.solve?.status.cost, r.lastError, r.solveError];

    // Same stamp, but a newer read has already published another result.
    const late = await start(false);
    await r.recompute();
    await late();
    const newer = r.solve?.status.cost;

    const previous = await start(true);
    await r.selectScope({project:1,target:{universe:9}});
    await r.recompute();
    const other = r.autoPlanning;
    await r.selectScope({project:1,target:{universe:7}});
    await previous();
    const switched = [other, r.autoPlanning, r.solveError, r.lastError];

    // The write reached the World, but verification failed. No document
    // notification is needed to refresh. Only the stamped error is current.
    const verify = await start(true);
    s.changeStrict(false);
    await verify();
    const refreshed = [r.selectedScope.strict_source, r.solve === null, r.solveError];
    await s.emit('solve-error', {session:s.session, project:1, universe:7, revision:s.revision,
      context_generation:1, message:'重算失败'});
    await r.refresh();
    const stamped = r.solveError;

    const old = await start(false, true);
    s.restart(false, false);
    await r.refresh();
    const current = await start(false, true);
    await old();
    const pending = [r.autoPlanning, r.busy, r.solve === null, r.solveError];
    await current();
    const settled = [r.autoPlanning, r.busy, r.solve?.status.cost];
    const obsolete = await start(true);
    s.install(2);
    await r.refresh();
    await obsolete();
    const reloaded = [r.solve === null, r.solveError, r.autoPlanning];
    return {cause, persisted, newer, switched, refreshed, stamped, pending, settled, reloaded};
  });
  assert.deepEqual(results, {
    cause:['找不到跨星球供给', [{location:{kind:'space'},flow:'Electricity'}], null, false],
    persisted:[91, '自动保存失败', null], newer:37,
    switched:[false, false, null, null], refreshed:[false, true, null], stamped:'重算失败',
    pending:[true, true, true, null], settled:[false, false, 91], reloaded:[true, null, false],
  });
  await close();
}

async function universeEdits(browser, url) {
  const {page, close} = await open(browser, url, 8, null, true);
  const state = await page.evaluate(async () => {
    const {runtime:r} = window.__syncProbe, s = window.__server;
    const {scopeMessage} = await import('/src/lib/runtime/scope.ts');
    const owner = {project:1, target:{universe:7}};
    const move = input => r.send(scopeMessage(owner, {'external-input':{reorder:{input,position:1}}}));
    const strict = value => r.setStrictSource(value, owner);
    const result = () => [r.solve?.status.cost, r.isSolvingCurrent];
    // First visit. Reordering distinct sources commits a document revision
    // but neither changes the numerical generation nor requests another LP.
    const first = s.delay('solve_scope');
    await r.selectScope({project:1,target:{universe:7}});
    await first.started;
    const sources = r.selectedScope.external_inputs, start = s.stats.length;
    await move(70);
    const order = r.selectedScope.external_inputs.map((row, i) =>
      [row.id, row.flow, row.location, row === sources[1-i]]);
    const updates = s.stats.slice(start).map(row => row.kind);
    const waiting = r.isSolvingCurrent;
    first.release();
    await new Promise(requestAnimationFrame);
    const initial = result();
    const second = s.delay('solve_scope');
    const retry = r.recompute();
    await second.started;
    const noOp = await strict(true);
    const rejected = await move(9999).then(() => false, () => true);
    second.release();
    await retry;
    const unchanged = result();
    const third = s.delay('solve_scope');
    const previous = r.recompute();
    await third.started;
    await strict(false);
    third.release();
    await previous;
    const replaced = result();
    // The edit is committed but its reply is still blocked. Neither kind of
    // obsolete solve response should appear before the new receipt arrives.
    const racing = [];
    for (const fail of [false, true]) {
      if (fail) s.rejectNextSolve();
      const solve = s.delay('solve_scope');
      const old = r.recompute();
      await solve.started;
      const write = s.delay('dispatch');
      const receipt = strict(!r.selectedScope.strict_source);
      await write.started;
      solve.release();
      const rejected = await old.then(() => false, () => true);
      racing.push([r.solve === null, r.solveError, r.isSolvingCurrent, rejected]);
      write.release();
      await receipt;
    }
    return {order, updates, waiting, initial, noOp:noOp.changed, rejected, unchanged, replaced, racing, latest:result()};
  });
  assert.deepEqual(state, {order:[[71,'Heat',{kind:'planet',name:'nauvis'},true],[70,'Electricity',{kind:'space'},true]],
    updates:['table'], waiting:true, initial:[37,false],
    noOp:false, rejected:true, unchanged:[37,false], replaced:[73,false],
    racing:[[true,null,false,false],[true,null,false,true]], latest:[73,false]});

  // A picker stays attached to its opening universe. A background edit of
  // another factory advances the document, but cannot renew that edit guard.
  await page.evaluate(() => {
    const {runtime} = window.__syncProbe, catalog = runtime.catalogIndex;
    runtime.catalogIndex = {...catalog, entries: [...catalog.entries,
      {kind:'planet', name:'fulgora', localized_name:'fulgora', categories:[]}]};
  });
  for (const [label, kind] of [['火箭发运','rocket-export'], ['轨道投送','orbital-drop']]) {
    await page.evaluate(() => window.__syncProbe.runtime.selectScope({project:1,target:{universe:7}}));
    const before = await page.evaluate(() => window.__syncProbe.runtime.captureEdit(1));
    const count = await page.evaluate(() => window.__server.transports.length);
    const add = async () => {
      await page.locator('[data-guide="manual"]').click();
      const menu = page.getByRole('dialog',{name:'选择要添加的机制'});
      await menu.getByRole('button',{name:label,exact:true}).click();
    };
    const picker = page.getByRole('dialog',{name:'选择' + label + '物品',exact:true});
    await add();
    await picker.waitFor();
    await page.keyboard.press('Escape');
    await picker.waitFor({state:'detached'});
    assert.equal(await page.evaluate(() => window.__server.transports.length), count);
    assert.deepEqual(await page.evaluate(() => window.__syncProbe.runtime.captureEdit(1)), before);
    await add();
    await picker.waitFor();
    await page.evaluate(async () => {
      const {runtime:r} = window.__syncProbe, s = window.__server;
      s.edit(0, !s.rows[0].enabled);
      await r.refresh();
      await r.selectScope({project:1,target:{universe:9}});
      r.selectUniverseLocation({filter:{kind:'space'}});
    });
    await picker.getByLabel('搜索原型').fill('iron-plate');
    await picker.getByRole('button',{name:'铁板',exact:true}).dblclick();
    await picker.waitFor({state:'detached'});
    assert.equal(await page.evaluate(() => window.__server.transports.length), count,
      'switching destination cancels the old menu without dispatch');
    // Independently replay the same late choice at its *original* destination.
    // Even a caller outside the menu cannot silently upgrade its stale guard.
    const rejected = await page.evaluate(async ({kind,before}) => {
      const r = window.__syncProbe.runtime;
      const commands = r.mechanicCommands({project:1, target:{universe:7}}, before);
      return commands.addMechanic({ kind, fields:[{select:{role:'item',value:{id:'iron-plate',quality:'normal'}}}] },
        {kind:'planet',name:'fulgora'}).then(() => false, () => true);
    }, {kind,before});
    assert.equal(rejected, true);
    await page.waitForFunction(n => window.__server.transports.length > n && !window.__syncProbe.runtime.busy, count);
    const writes = await page.evaluate(n => window.__server.transports.slice(n), count);
    assert.deepEqual(writes, [{expected:before, message:{scope:'edit',action:{
      project:1, target:{universe:7}, action:{'add-mechanic':{
        location:{kind:'planet',name:'fulgora'},
        mechanic:{kind,fields:[{select:{role:'item',value:{id:'iron-plate',quality:'normal'}}}]},
      }},
    }}}]);
    assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[0].scopes.filter(({id}) => 'universe' in id).map(u => u.mechanics.length)),
      [0,0], 'a stale addition must not leave an empty row in either universe');
    assert.equal(await page.evaluate(() => window.__syncProbe.runtime.selectedScope.mechanics.length), 0);
    assert.deepEqual(await page.evaluate(() => window.__syncProbe.runtime.universeLocations.filter), {kind:'space'});
  }
  await close();
  console.log(mode, 'universe first solve, numerical invalidation and captured transport destination passed');
}

// Mirrors quality_ceiling.rs: an unchanged card uses a high-grade ingredient
// only while a disabled machine in another scope raises the project's ceiling.
async function sharedQuality(browser, url) {
  const {page, close} = await open(browser, url, 1, {quality:true});
  const chip = page.locator('.mech-card .flow-chip').first();
  const grade = async expected => {
    await chip.waitFor();
    assert.match(await chip.getAttribute('aria-label'), expected);
  };
  await grade(/稀有/);
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  const panel = page.getByRole('region',{name:'机制流筛选'});
  async function refresh(swap) {
    await page.evaluate(async swap => {
      const s = window.__server;
      if (swap) s.swapSibling();
      else s.edit(0, !s.rows[0].enabled);
      await window.__syncProbe.runtime.refresh();
      await window.__syncProbe.tick();
    }, swap);
    await waitFor(async () => !/正在读取|读取失败/.test(await panel.textContent()));
  }
  await refresh(false);
  await grade(/稀有/);
  await refresh(true);
  await grade(/普通/);
  await panel.getByRole('button',{name:'选择消耗对象',exact:true}).click();
  await panel.locator('.flow-option').getByText('铁矿石',{exact:true}).click();
  await panel.getByRole('combobox',{name:'消耗品质'}).selectOption('rare');
  assert.equal(await page.locator('[data-mechanic-row]').count(), 0);
  await refresh(true);
  await grade(/稀有/);
  assert.equal(await page.locator('[data-mechanic-row]').count(), 1);
  // The toggle only changed its solve generation. The two grade changes
  // must each refresh the card and filter with one shared IPC request.
  assert.deepEqual(await page.evaluate(() => window.__layoutCalls
    .filter(c => c.command === 'mechanic_preview_batch').map(c => c.args.request.revision)), [0, 2, 3]);
  // A peer's ID at the same index and an out-of-range index both miss.
  // They must not remove valid or repeated positions from the same page.
  const pages = await page.evaluate(async () => {
    const r = window.__syncProbe.runtime, p = r.selectedProject;
    const [local, located] = p.scopes;
    const read = async (owner, peer) => {
      const request = r.previewRequest({project:p.id, target:owner.id});
      const id = owner.mechanics[0].id;
      const rows = [[0,id], [0,peer.mechanics[0].id], [owner.mechanics.length,id], [0,id]];
      const values = await window.__TAURI_INTERNALS__.invoke('mechanic_preview_batch', {request, rows});
      return values.map(row => row?.id ?? null);
    };
    return [await read(local, located), await read(located, local)];
  });
  assert.deepEqual(pages, [[1,null,null,1], [6,null,null,6]]);
  await close();
  console.log(mode, 'implicit quality and sparse coefficient cache passed');
}

async function previewRaces(browser, url) {
  const {page, close} = await open(browser, url, 1200);
  await page.evaluate(() => { window.__held = window.__server.delay('mechanic_preview_batch'); });
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  await page.evaluate(() => window.__held.started);
  const panel = page.getByRole('region',{name:'机制流筛选'});
  assert.match(await panel.textContent(), /正在读取/);
  // Page one, including off-screen boiler #84, was captured at revision
  // zero. Its delayed response must not be joined by the new generation.
  await page.evaluate(async () => {
    window.__server.change(83, {input:35});
    await window.__syncProbe.runtime.refresh();
  });
  const ready = () => waitFor(async () => !/正在读取|读取失败/.test(await panel.textContent()));
  await ready();
  await panel.getByRole('button',{name:'选择产出对象',exact:true}).click();
  await panel.getByRole('textbox',{name:'搜索筛选对象'}).fill('钢材');
  await panel.locator('.flow-option').getByText('钢材',{exact:true}).click();
  const ids = () => page.locator('[data-mechanic-row]').evaluateAll(
    nodes => nodes.map(node => Number(node.dataset.mechanicRow)));
  assert.deepEqual(await ids(), [1200]);
  await page.evaluate(async () => {
    window.__held.release();
    await new Promise(requestAnimationFrame);
  });
  assert.deepEqual(await ids(), [1200]);
  await page.evaluate(() => window.__syncProbe.runtime.undo());
  await ready();
  assert.deepEqual(await ids(), [84,1200]);
  await page.evaluate(() => window.__syncProbe.runtime.redo());
  await ready();
  assert.deepEqual(await ids(), [1200]);
  const requests = await page.evaluate(() => window.__layoutCalls
    .filter(c => c.command === 'mechanic_preview_batch').map(c => ({...c.args.request,rows:c.args.rows})));
  assert.equal(requests.filter(c => c.revision === 1).length, 3);
  for (const revision of [2,3]) {
    assert.deepEqual(requests.filter(c => c.revision === revision).flatMap(c => c.rows), [[83,84]]);
  }
  await close();
  console.log(mode, 'preview pages, stale replies, sparse refresh and undo/redo passed');
}

// Force layout after Svelte's reactive work. RAF is the next frame callback,
// including any wait for vsync. It does not measure the end of painting.
async function measure({tasks, full, count}) {
  const s = window.__server, {runtime:r, tick} = window.__syncProbe;
  const first = document.querySelector('.mech-card');
  const encoder = new TextEncoder();
  const samples = [];
  await new Promise(requestAnimationFrame);
  const steps = tasks ?? Array.from({length:count + 4}, () => full ? ['tail'] : ['tail','unchanged']).flat();
  const warming = tasks ? 4 * new Set(tasks).size : full ? 4 : 8;
  s.force(full ? 'full' : null);
  for (const [i, task] of steps.entries()) {
    const doc = r.document;
    const old = r.selectedScope.mechanics;
    const index = tasks ? s.replay(i).index : old.length - 1;
    const entry = old[index], stable = index === 0 ? 1 : 0;
    const unchanged = task === 'unchanged';
    if (!tasks && !unchanged) s.edit(index, !entry.enabled);
    const j = s.stats.length, t0 = performance.now();
    await r.refresh();
    const refreshed = performance.now();
    await tick();
    const height = first.getBoundingClientRect().height;
    const ready = performance.now();
    await new Promise(requestAnimationFrame);
    const frame = performance.now();
    const { kind, encode, decode } = s.stats[j];
    if (s.stats.length !== j+1 || kind !== (full ? 'full' : unchanged ? 'current' : 'row')) {
      throw Error('unexpected IPC ' + JSON.stringify(s.stats.slice(j)));
    }
    const next = r.selectedScope.mechanics;
    if (!height || !first.isConnected || old[stable] !== next[stable] || old[index] !== entry ||
        unchanged !== (r.document === doc) || r.revision !== s.revision ||
        r.activeHistory?.undo !== s.actions?.undo || r.activeHistory?.redo !== s.actions?.redo ||
        JSON.stringify(next[index]) !== JSON.stringify(s.rows[index])) {
      throw Error('inconsistent snapshot or remounted card at ' + i);
    }
    if (tasks && index === 1) {
      const label = document.querySelector('[data-mechanic-id="' + entry.id + '"] .config-preview')?.ariaLabel;
      const n = next[index].mechanic.modules.modules.length;
      if (!label?.includes('：' + n + ' 个机器插件')) throw Error('stale module preview ' + label);
    }
    if (i >= warming) {
      samples.push({task, bytes:encoder.encode(s.response).length, encode, decode,
        refresh:refreshed-t0, ready:ready-t0, client:ready-t0-encode-decode, raf:frame-t0});
    }
  }
  return samples;
}

async function memory(session) {
  await session.send('HeapProfiler.collectGarbage');
  const {metrics} = await session.send('Performance.getMetrics');
  const {nodes, jsEventListeners} = await session.send('Memory.getDOMCounters');
  return {nodes, jsEventListeners, jsHeap:metrics.find(m => m.name === 'JSHeapUsedSize').value};
}

// Count real registrations on one extra refresh, without instrumenting the
// timed series. Scroll only after the series, so tail edits stay off-screen.
async function listenersAndTail(page) {
  const result = await page.evaluate(async () => {
    const s = window.__server, {runtime:r, tick} = window.__syncProbe;
    const add = EventTarget.prototype.addEventListener;
    const list = document.querySelector('.mech-list');
    let added = 0;
    EventTarget.prototype.addEventListener = function(...args) {
      if (this.parentElement === list) added++;
      return add.apply(this,args);
    };
    const tail = s.rows.at(-1);
    try {
      s.force(null);
      s.edit(s.rows.length-1, !tail.enabled);
      await r.refresh();
      await tick();
    } finally {
      EventTarget.prototype.addEventListener = add;
    }
    return {added, children:list.children.length, tail:tail.id, off:tail.enabled};
  });
  const row = page.locator('[data-mechanic-row="' + result.tail + '"]');
  await row.scrollIntoViewIfNeeded();
  await row.locator('.mech-card').waitFor();
  await row.locator('.flow-chip').first().waitFor();
  assert.equal(await row.locator('.mech-card.off').count(), Number(result.off));
  return result;
}


// The desktop list has no numbered pages. After searching, scroll one
// viewport and check the newly visible virtualized row, then clear the query.
async function searchAndScroll(page, n) {
  const opened = await page.evaluate(() => performance.now());
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  const field = page.getByRole('textbox',{name:'即时搜索机制'});
  await field.waitFor();
  await page.waitForFunction(() => !document.querySelector('.filter-status')?.textContent.includes('正在读取'),
    null, {timeout:120000});
  const result = await field.evaluate(async (input, {opened,n}) => {
    const {tick} = window.__syncProbe;
    const index = performance.now() - opened;
    const calls = window.__layoutCalls;
    const pages = calls.filter(c => c.command === 'mechanic_preview_batch');
    const requests = pages.length;
    const pageSizes = pages.map(p => p.args.rows.length);
    const center = document.querySelector('.center');
    const list = document.querySelector('.mech-list');
    const search = [], scroll = [];
    async function change(value) {
      input.value = value;
      input.dispatchEvent(new Event('input',{bubbles:true}));
      await tick();
      void list.offsetHeight;
    }
    for (let i=0; i<24; i++) {
      await new Promise(requestAnimationFrame);
      const t0 = performance.now();
      await change('iron-plate');
      const t1 = performance.now();
      const rows = list.querySelectorAll('[data-mechanic-row]');
      if (rows.length !== n-1 || rows[0].dataset.mechanicRow !== '11') throw Error('wrong filter result');
      await new Promise(requestAnimationFrame);
      const t2 = performance.now();
      const y = center.scrollTop;
      center.scrollTop += center.clientHeight;
      await new Promise(requestAnimationFrame);
      await new Promise(requestAnimationFrame);
      const t3 = performance.now();
      const box = center.getBoundingClientRect();
      if (center.scrollTop <= y || !Array.from(list.querySelectorAll('.mech-card')).some(node => {
        const rect = node.getBoundingClientRect();
        return rect.top > box.top && rect.bottom < box.bottom;
      })) throw Error('virtual rows not visible after scrolling');
      if (i >= 4) { search.push(t1-t0); scroll.push(t3-t2); }
      center.scrollTop = y;
      await change('');
    }
    return {index, requests, pageSizes, search, scroll};
  }, {opened,n});
  assert.ok(result.pageSizes.length && result.pageSizes.every(size => size <= 512));
  assert.ok(result.requests <= Math.ceil(n/512) + 5, 'bounded flow preview requests');
  assert.equal(await page.locator('[data-mechanic-row]').count(), n);
  return result;
}

function summary(samples) {
  return Object.fromEntries([...new Set(samples.map(s => s.task))].map(task => {
    const rows = samples.filter(s => s.task === task);
    const pairs = {};
    for (const key of ['bytes','encode','decode','refresh','ready','client','raf']) {
      const vals = rows.map(r => r[key]).sort((a,b) => a-b);
      pairs[key] = [0.5,0.95].map(p => +vals[Math.ceil(p * vals.length)-1].toFixed(3));
    }
    return [task, {n:rows.length, ...pairs}];
  }));
}

async function benchmark(browser, url, n, fixture, merged, full) {
  const {page, close} = await open(browser, url, n, fixture);
  const initialReady = await page.evaluate(() => performance.now());
  if (!merged) await ungroup(page);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Performance.enable');
  const before = await memory(cdp);
  const samples = await page.evaluate(measure, {tasks:fixture?.tasks, full, count:Number(process.env.SYNC_COUNT ?? 20)});
  const after = await memory(cdp);
  const drag = await listenersAndTail(page);
  const result = {kind:fixture ? 'rust' : 'seed', rows:n, merged, full, initialReady,
    summary:summary(samples), before, after, drag};
  console.log(JSON.stringify(result));
  output.samples.push({...result, samples});
  await close();
}

withSite(async (browser, url) => {
  await regressions(browser,url);
  await lateSubscription(browser,url);
  await factoryRaces(browser,url);
  await naturalSources(browser,url);
  await gameRaces(browser,url);
  await workspaceEvents(browser,url);
  await universeEdits(browser,url);
  await universePlanning(browser,url);
  await scalarEdits(browser,url);
  await sharedQuality(browser,url);
  await previewRaces(browser,url);
  for (const n of list(process.env.SYNC_ROWS).map(Number)) {
    for (const full of [false,true]) await benchmark(browser,url,n,null,true,full);
  }
  for (const file of list(process.env.SYNC_FIXTURES)) {
    const fixture = JSON.parse(fs.readFileSync(file,'utf8'));
    const n = fixture.document.projects[0].scopes[0].mechanics.length;
    assert.equal(fixture.edits.length, fixture.tasks.length);
    if (process.env.SYNC_SEARCH) {
      const {page, close} = await open(browser, url, n, fixture);
      const timings = await searchAndScroll(page,n);
      (output.search ??= []).push({n,...timings});
      console.log('filter + scroll', n, JSON.stringify(timings));
      await close();
      if (process.env.SYNC_SEARCH === 'only') continue;
    }
    for (const merged of [true,false]) {
      for (const full of [false,true]) await benchmark(browser,url,n,fixture,merged,full);
    }
  }
  if (process.env.SYNC_OUT) fs.writeFileSync(process.env.SYNC_OUT, JSON.stringify(output));
}).catch(e => { console.error(e); process.exitCode = 1; });
