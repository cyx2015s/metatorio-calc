const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5226)}, async (browser, url) => {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 1);
  await page.goto(url);
  await page.locator('.mech-card').waitFor();
  const result = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const invoke = window.__TAURI_INTERNALS__.invoke, pending = [];
    window.__TAURI_INTERNALS__.invoke = (command, args) => command === 'catalog_index'
      ? new Promise((resolve, reject) => pending.push({resolve, reject})) : invoke(command, args);
    const index = marker => ({context_id: 'test', session:'browser', stamp:{installation:1,locale:0},
      qualities: ['normal'], names: {marker}, entries: []});
    runtime.clearCatalogCache();
    const old = runtime.loadCatalogIndex();
    runtime.clearCatalogCache();
    const fresh = runtime.loadCatalogIndex();
    const requestsAfterClear = pending.length;
    // Avoid hanging on a broken implementation that reused the old request.
    if (requestsAfterClear !== 2) return {requestsAfterClear};
    const iconRevision = runtime.iconRevision;
    pending[0].resolve(index('old'));
    await old;
    const stalePublished = runtime.catalogIndex !== null;
    const shared = runtime.loadCatalogIndex();
    const requestsAfterOld = pending.length;
    pending[1].resolve(index('fresh'));
    await Promise.all([fresh, shared]);
    const first = {marker: runtime.catalogIndex.names.marker, icons: runtime.iconRevision - iconRevision};

    runtime.clearCatalogCache();
    const staleFailure = runtime.loadCatalogIndex();
    runtime.clearCatalogCache();
    const replacement = runtime.loadCatalogIndex();
    const previousError = runtime.lastError;
    pending[2].reject('stale catalog failure');
    await staleFailure;
    const staleError = runtime.lastError !== previousError;
    const joined = runtime.loadCatalogIndex();
    const requestsAfterFailure = pending.length;
    pending[3].resolve(index('replacement'));
    await Promise.all([replacement, joined]);

    runtime.clearCatalogCache();
    const late = runtime.loadCatalogIndex();
    runtime.clearCatalogCache();
    const latest = runtime.loadCatalogIndex();
    pending[5].resolve(index('latest'));
    await latest;
    pending[4].resolve(index('late'));
    await late;
    await runtime.loadCatalogIndex();
    const finalMarker = runtime.catalogIndex.names.marker;
    runtime.clearCatalogCache();
    const failure = runtime.loadCatalogIndex();
    pending[6].reject('current catalog failure');
    await failure;
    const currentError = runtime.lastError;
    const retry = runtime.loadCatalogIndex();
    pending[7].resolve(index('recovered'));
    await retry;
    return {requestsAfterClear, stalePublished, requestsAfterOld, first, staleError,
      requestsAfterFailure, finalMarker, currentError, recovered: runtime.catalogIndex.names.marker,
      totalRequests: pending.length};
  });
  assert.deepEqual(result, {requestsAfterClear: 2, stalePublished: false, requestsAfterOld: 2,
    first: {marker: 'fresh', icons: 1}, staleError: false, requestsAfterFailure: 4, finalMarker: 'latest', currentError: 'current catalog failure', recovered: 'recovered', totalRequests: 8});
  await page.reload();
  await page.locator('.mech-card').waitFor();
  await checkModuleContext(page);
  await checkPinnedContext(page);
  assert.deepEqual(errors, []);
  await checkColdInstall(browser, url);
  await checkColdStartup(browser, url);
  await checkActiveCatalog(browser, url);
  console.log('Catalog cache passed: pending requests, context-bound equipment and safe module paste.');
}).catch(error => {console.error(error); process.exitCode = 1;});

async function checkColdInstall(browser, url) {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const projects = window.__layoutDocument.projects;
    for (const [id, context_id] of [[3,'slow'],[5,'missing'],[7,'live'],[9,'removed'],[11,'race'],[13,'rejected']]) {
      const p = structuredClone(projects[0]);
      Object.assign(p, {id, context_id, name:context_id});
      p.factories[0].id = id + 1;
      projects.push(p);
    }
    const game = window.cold = {installed:{live:70}, loads:{}, bases:[], guards:[], solves:Promise.withResolvers()};
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    ipc.invoke = async (cmd,args) => {
      // The shared layout fixture otherwise injects an unrelated timed solve.
      if (cmd === 'plugin:event|listen' && args.event === 'solve-result') return args.handler;
      if (cmd === 'sync_document') {
        game.bases.push(args.base);
        const reply = await invoke(cmd,args);
        if (args.base === reply.revision) reply.update = {kind:'current',base:args.base};
        reply.context_generations = [];
        reply.offline_generations = [];
        reply.catalog_stamps = Object.entries(game.installed).map(([id,installation]) => [id,{installation,locale:0}]);
        for (const {id,context_id} of projects) {
          const stamp = game.installed[context_id];
          if (stamp != null) reply.context_generations.push([id,stamp]);
          else reply.offline_generations.push([id,100+id]);
        }
        return reply;
      }
      if (cmd === 'catalog_index') {
        const id = args.contextId;
        const n = game.loads[id] = (game.loads[id] ?? 0) + 1;
        if (id === 'missing') throw Error('目录不可用');
        if (id === 'test' && n === 1) game.installed.test = 11;
        if (id === 'slow') game.installed.slow = 30;
        if (id === 'race') game.installed.race = 110;
        if (id === 'rejected') game.installed.rejected = 130;
        const index = {...await invoke(cmd,args),context_id:id,stamp:{installation:game.installed[id] ?? 90,locale:0},
          names:{marker:id+'-'+game.installed[id]+'-'+n}};
        // Simulate replacement after the cold read, before the publication.
        if (id === 'test' && n === 1) game.installed.test = 12;
        if (id === 'slow' && n === 1) await new Promise(resolve => game.release = resolve);
        if (id === 'race' && n === 1) await new Promise(resolve => game.race = resolve);
        if (id === 'rejected' && n === 1) await new Promise((_,reject) => game.reject = reject);
        // The 'removed' store disappeared before the sync. No generation for it.
        return index;
      }
      if (cmd === 'solve_scope') {
        // Selecting another project starts a recompute. Control whether
        // the resulting document refresh arrives before or after the index.
        await game.solves.promise;
        const project = projects.find(p => p.id === args.project);
        const generation = game.installed[project.context_id];
        if (generation == null) throw Error('目录不可用');
        return {session:'browser', scope:'factory', result:{
          project:project.id, ...args.target, revision:window.__layoutEdits.revision,
          report:{context_generation:generation}, status:{status:'solved', cost:0, mechanics:[], flows:[]},
        }};
      }
      if (cmd === 'dispatch') game.guards.push(args.expected);
      return invoke(cmd,args);
    };
  });
  await page.goto(url);
  await page.evaluate(async () => { cold.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  await page.waitForFunction(() => cold.runtime.ready);
  const first = await page.evaluate(async () => {
    const r = cold.runtime;
    await Promise.all([r.loadCatalogIndex(),r.loadCatalogIndex(),r.refreshContexts()]);
    const scope = {project:1,target:{factory:2}};
    const observed = {marker:r.catalogIndex?.names.marker, reads:cold.loads.test,
      bases:cold.bases.slice(), preview:r.previewRequest(scope).context_generation};
    await r.setFactoryName('同一目录',scope);
    return {...observed,edit:cold.guards.at(-1).context_generation,name:r.selectedFactory.name};
  });
  assert.deepEqual(first, {marker:'test-12-2',reads:2,bases:[null,0],preview:12,edit:12,name:'同一目录'},
    'obtain the new generation with one incremental sync and never certify the first index under it');

  const switched = await page.evaluate(async () => {
    const r = cold.runtime, before = cold.bases.length;
    await r.selectProject(3);
    const old = r.loadCatalogIndex();
    await r.selectProject(7);
    await r.loadCatalogIndex();
    cold.release();
    await old;
    const marker = r.catalogIndex?.names.marker, unrelated = cold.bases.length - before;
    await r.selectProject(3);
    const index = await r.loadCatalogIndex();
    return {marker,unrelated,selected:index?.names.marker,guard:r.captureEdit(3).context_generation,
      bases:cold.bases.slice(before),reads:cold.loads.slow};
  });
  assert.deepEqual(switched, {marker:'live-70-1',unrelated:0,selected:'slow-30-2',guard:30,bases:[1],reads:2});

  const offline = await page.evaluate(async () => {
    const r = cold.runtime, before = cold.bases.length;
    await r.selectProject(5);
    await new Promise(resolve => requestAnimationFrame(resolve));
    const failed = cold.bases.length - before;
    const scope = {project:5,target:{factory:6}};
    const preview = r.previewRequest(scope).context_generation;
    await r.setFactoryName('仍可编辑',scope);
    const name = r.selectedFactory.name;
    const guard = cold.guards.at(-1).context_generation;
    const start = cold.bases.length;
    await r.selectProject(9);
    const index = await r.loadCatalogIndex();
    await new Promise(resolve => requestAnimationFrame(resolve));
    return {failed,preview,guard,name,installed:index != null || r.catalogIndex != null,
      bases:cold.bases.slice(start),reads:cold.loads.removed};
  });
  assert.deepEqual(offline,{failed:0,preview:null,guard:105,name:'仍可编辑',installed:false,bases:[2],reads:1},
    'missing and removed stores retain offline guards and cannot drive a refresh loop');
  await page.evaluate(() => cold.solves.resolve());
  await page.waitForFunction(() => !cold.runtime.isSolvingCurrent);
  assert.equal(await page.evaluate(() => cold.loads.removed),1,'unrelated solver replies do not retry a failed read');
  await page.evaluate(() => cold.runtime.selectProject(11));
  await page.waitForFunction(() => cold.race && cold.runtime.captureEdit(11).context_generation === 110);
  const race = await page.evaluate(async () => {
    const before = cold.bases.length;
    const waiting = cold.runtime.catalogIndex === null;
    const first = cold.runtime.loadCatalogIndex();
    cold.race();
    await first;
    return [waiting,cold.loads.race,cold.bases.length - before,cold.runtime.catalogIndex.names.marker,
      cold.runtime.captureEdit(11).context_generation];
  });
  assert.deepEqual(race,[true,1,0,'race-110-1',110], 'the recompute already published the generation while the first read was pending');
  await page.evaluate(() => cold.runtime.selectProject(13));
  await page.waitForFunction(() => cold.reject && cold.runtime.captureEdit(13).context_generation === 130);
  const recovered = await page.evaluate(async () => {
    const read = cold.runtime.loadCatalogIndex();
    cold.reject(Error('retired installation'));
    const index = await read;
    return [cold.loads.rejected,index?.names.marker,cold.runtime.lastError];
  });
  assert.deepEqual(recovered,[2,'rejected-130-2',null],'a new install can retire the old worker before it serializes');
  assert.deepEqual(errors,[]);
  await page.close();
}

async function checkModuleContext(page) {
  const initial = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const {createMechanicActions} = await import('/src/lib/mechanics/actions.ts');
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const game = window.__equipment = {runtime, slots:4, generation:1, active:'test', opened:[], writes:0};
    window.__catalogSource = () => ({active:game.active,installation:game.generation});
    window.__layoutDocument.projects[0].context_id = null;
    ipc.invoke = async (command, args) => {
      if (command === 'editor_facts' && args.kind.device?.kind === 'recipe') {
        // Like the shell, an empty context ID cannot resolve any machine.
        if (args.contextId !== 'test' || game.slots == null) return null;
        const facts = await invoke(command, args);
        return {...facts, module_slots:game.slots,
          controls:{...facts.controls, fuel:game.slots === 4 ? 'item' : null},
          machine_energy_source:game.slots === 4 ? 'burner' : 'electric'};
      }
      if (command === 'mechanic_options' && args.field === 'module') {
        game.frame = args.request;
        const slots = game.slots;
        if (game.hold) await game.hold;
        if (slots == null) throw Error('missing device');
        const choice = await invoke(command, args);
        return {...choice, slots};
      }
      if (command === 'dispatch' && args.message.action?.action?.mechanic) game.writes++;
      const data = await invoke(command, args);
      if (command === 'sync_document') data.context_generations = game.generation == null ? [] : [[1, game.generation]];
      return data;
    };
    runtime.clearCatalogCache();
    await runtime.refresh();
    await runtime.refreshContexts();
    await runtime.loadCatalogIndex();
    game.actions = createMechanicActions(runtime, {project:1, target:{factory:2}}, {
      select: request => game.opened.push(request), notice: () => {},
    });
    await game.actions.pick(1, 'module', 0);
    return [runtime.effectiveContextId, game.frame, game.opened.length];
  });
  assert.deepEqual(initial, ['test', {
    session:'browser',project:1,revision:0,scope:{factory:2},context_generation:1,
  }, 1], 'an unpinned project follows the active game in the published World frame');
  const card = page.locator('[data-mechanic-id="1"]');
  await card.locator('.settings-button').waitFor();
  await card.locator('.config-preview').click();
  const panel = page.getByRole('dialog', {name:'插件与插件塔', exact:true});
  const slot = i => panel.getByRole('button', {name:'空插件槽 ' + i, exact:true});
  await slot(4).waitFor();
  await panel.getByRole('button', {name:'复制配置'}).click();
  const moduleCount = panel.locator('.me-beacon-module input');
  for (const value of ['', '2.5', '1e-400']) {
    await moduleCount.evaluate((input, text) => {
      input.value = text;
      input.dispatchEvent(new Event('change', {bubbles:true}));
    }, value);
    assert.equal(await moduleCount.inputValue(), '16', 'do not coerce a blank or invalid count to zero');
  }

  const changed = await page.evaluate(async () => {
    const game = window.__equipment;
    const before = game.runtime.revision;
    let release;
    game.hold = new Promise(resolve => release = resolve);
    const late = game.actions.pick(1, 'module', 0);
    game.generation++;
    game.slots = 6;
    await game.runtime.refresh();
    release();
    await late;
    await game.opened[0].onSelect('speed-module-3', 'normal');
    return [game.runtime.revision === before, game.opened.length, game.writes];
  });
  assert.deepEqual(changed, [true, 1, 0], 'old module permissions and open pickers cannot commit');
  await slot(6).waitFor();
  await card.locator('.settings-button').waitFor({state:'detached'});

  await page.evaluate(async () => {
    const game = window.__equipment;
    game.generation++;
    game.slots = null;
    await game.runtime.refresh();
  });
  await slot(6).waitFor({state:'detached'});
  await panel.getByRole('button', {name:'粘贴配置'}).click();
  await panel.getByText(/已保留当前插件配置/).waitFor();
  assert.equal(await page.evaluate(() => window.__equipment.writes), 0);
  await moduleCount.fill('0');
  await moduleCount.press('Tab');
  await page.waitForFunction(() => window.__equipment.writes === 1 && !window.__equipment.runtime.busy);
  assert.equal(await page.evaluate(() => window.__layoutCalls.findLast(call =>
    call.command === 'dispatch' && call.args.message.action?.action?.mechanic)
    .args.message.action.action.mechanic.action.module['set-beacon-module-count'].count), 0);
  assert.equal(await page.evaluate(() =>
    window.__equipment.runtime.selectedFactory.mechanics[0].mechanic.modules.beacons[0].modules[0][1]), 0);
  assert.equal(await page.evaluate(async () => {
    window.__layoutDocument.projects[0].context_id = 'not-installed';
    await window.__equipment.runtime.refresh();
    return window.__equipment.runtime.effectiveContextId;
  }), 'not-installed', 'a missing pinned game never silently uses the active one');
}

async function checkPinnedContext(page) {
  const unavailable = await page.evaluate(async () => {
    const game = window.__equipment, runtime = game.runtime;
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const sample = (await invoke('list_contexts')).contexts[0];
    game.list = active => ({active, contexts: [...(active ? [active] : []), ...(game.generation == null ? [] : ['test'])]
      .map(id => ({...sample, id, name:id, active:id === active}))});
    game.active = 'B';
    game.generation = null;
    game.machineRequests = 0;
    window.__layoutDocument.projects[0].context_id = 'test';
    ipc.invoke = async (command, args) => {
      if (command === 'list_contexts') return game.pendingList ?? game.list(game.active);
      if (command === 'editor_facts' && args.kind.device?.kind === 'recipe') game.machineRequests++;
      if (command === 'catalog_index' && game.generation == null) throw Error('unavailable');
      return invoke(command, args);
    };
    await runtime.refresh();
    await runtime.refreshContexts();
    return [runtime.effectiveContextId, runtime.activeContext.id, runtime.catalogIndex?.context_id ?? null];
  });
  assert.deepEqual(unavailable, ['test', 'B', null]);
  const recovered = await page.evaluate(async () => {
    const game = window.__equipment, runtime = game.runtime;
    const before = runtime.revision;
    game.generation = 4;
    game.slots = 5;
    await Promise.all([runtime.refresh(), runtime.refreshContexts()]);
    await runtime.loadCatalogIndex();
    return [before === runtime.revision, runtime.catalogIndex?.context_id];
  });
  assert.deepEqual(recovered, [true, 'test']);
  const toggle = page.locator('[data-mechanic-id="1"] .config-preview');
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click();
  await page.getByRole('button', {name:'空插件槽 5', exact:true}).waitFor();
  const latest = await page.evaluate(async () => {
    const game = window.__equipment, runtime = game.runtime;
    await game.actions.pick(1, 'module', 0);
    if (game.frame.context_generation !== 4) throw Error('picker read a different context');
    const picker = game.opened.at(-1);
    const key = runtime.prototypeKey, requests = game.machineRequests, writes = game.writes;
    // Two old requests finish after C, one successfully and one with an error.
    const delayed = Promise.withResolvers(), failed = Promise.withResolvers();
    game.pendingList = delayed.promise;
    const first = runtime.refreshContexts();
    game.pendingList = failed.promise;
    const second = runtime.refreshContexts();
    game.pendingList = null;
    game.active = 'C';
    await Promise.all([runtime.refresh(), runtime.refreshContexts()]);
    delayed.resolve(game.list('B'));
    failed.reject(Error('stale game list'));
    await Promise.all([first, second]);
    await picker.onSelect('speed-module-3', 'normal');
    return [runtime.activeContext.id, runtime.effectiveContextId, key === runtime.prototypeKey,
      game.machineRequests - requests, game.writes - writes];
  });
  assert.deepEqual(latest, ['C', 'test', true, 0, 1], 'unrelated active context changes keep pinned editors live');
  await page.waitForFunction(() => !window.__equipment.runtime.busy);
  assert.deepEqual(await page.evaluate(() =>
    window.__equipment.runtime.selectedFactory.mechanics[0].mechanic.modules.modules[0]),
    {id:'speed-module-3', quality:'normal'});
}

async function checkColdStartup(browser, url) {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const game = window.pinned = {installed:null,reads:0,bases:[]};
    // A pinned project can use its data even when no global default exists.
    window.__catalogSource = () => ({active:null,installation:game.installed});
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    ipc.invoke = async (cmd,args) => {
      if (cmd === 'plugin:event|listen' && args.event === 'solve-result') return args.handler;
      if (cmd === 'catalog_index') {
        game.reads++;
        game.installed = 88;
      }
      const result = await invoke(cmd,args);
      if (cmd === 'list_contexts') return {active:null, contexts:game.detached ? [] : result.contexts};
      if (cmd === 'sync_document') {
        game.bases.push(args.base);
        if (game.installed) result.context_generations = [[1,game.installed]];
        else result.offline_generations = [[1,0]];
        if (args.base === result.revision) result.update = {kind:'current',base:args.base};
      }
      return result;
    };
  });
  await page.goto(url);
  const custom = page.getByRole('button', {name:'+ 添加外部输入', exact:true});
  await custom.click();
  await page.getByRole('dialog', {name:'添加外部输入流'}).waitFor();
  const cold = await page.evaluate(async () => {
    const {runtime:r} = await import('/src/lib/runtime/store.svelte.ts');
    await Promise.all([r.loadCatalogIndex(),r.loadCatalogIndex(),r.refreshContexts()]);
    return {active:r.activeContext, selected:r.effectiveContextId, loaded:r.contexts[0].loaded,
      reads:pinned.reads, bases:pinned.bases, installed:r.catalogIndex?.stamp.installation,
      edit:r.captureEdit(1).context_generation, preview:r.previewRequest({project:1,target:{factory:2}}).context_generation};
  });
  assert.deepEqual(cold, {active:null, selected:'test', loaded:true, reads:1, bases:[null,0],
    installed:88, edit:88, preview:88});
  assert.equal(await page.getByText('未载入游戏数据',{exact:true}).count(), 0);
  await page.keyboard.press('Escape');
  await page.evaluate(async () => {
    const {runtime:r} = await import('/src/lib/runtime/store.svelte.ts');
    pinned.detached = true;
    await r.refreshContexts();
  });
  await page.locator('.status-pill .status-text').filter({hasText:/^test$/}).waitFor({timeout:5000});
  assert.equal(await custom.isEnabled(),true);
  assert.equal(await page.getByRole('button',{name:'选择游戏数据',exact:true}).count(),0);
  assert.deepEqual(errors, []);
  await page.close();
}

async function checkActiveCatalog(browser, url) {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 1);
  await page.addInitScript(() => {
    window.__layoutDocument.projects[0].context_id = null;
    const state = window.activeGame = {active:'A', epoch:20, installs:{A:7,B:8}, locale:0, reads:[]};
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const stamp = id => ({installation:state.installs[id],locale:state.locale});
    ipc.invoke = async (cmd,args) => {
      if (cmd === 'plugin:event|listen' && args.event === 'solve-result') return args.handler;
      if (cmd === 'sync_document') {
        const result = await invoke(cmd,args);
        if (args.base === result.revision) result.update = {kind:'current',base:args.base};
        return {...result,active_context:state.active,context_generations:[[1,state.epoch]],
          catalog_stamps:Object.keys(state.installs).map(id => [id,stamp(id)])};
      }
      if (cmd === 'list_contexts') {
        const active = state.active;
        const sample = (await invoke(cmd,args)).contexts[0];
        if (state.list) await state.list.promise;
        return {active,contexts:['A','B'].map(id => ({...sample,id,name:id,active:id===active}))};
      }
      if (cmd === 'catalog_index') {
        const id = args.contextId, version = stamp(id);
        const marker = id + '-' + version.installation + '-' + version.locale;
        state.reads.push(marker);
        const result = await invoke(cmd,{contextId:'test'});
        const first = {...result.entries[0],localized_name:marker};
        if (state.hold) await state.hold.promise;
        return {...result,context_id:id,stamp:version,names:{marker},entries:[first,...result.entries.slice(1)]};
      }
      return invoke(cmd,args);
    };
  });
  await page.goto(url);
  await page.locator('.mech-card').waitFor();
  const observed = await page.evaluate(async () => {
    const {runtime:r} = await import('/src/lib/runtime/store.svelte.ts');
    const g = activeGame;
    const read = () => {
      const {kind,name} = r.catalogIndex.entries[0];
      return [r.activeContext?.id,r.effectiveContextId,r.catalogIndex.names.marker,r.localizedName(kind,name),
        r.captureEdit(1).context_generation,r.previewRequest({project:1,target:{factory:2}}).context_generation];
    };
    await r.loadCatalogIndex();
    const initial = read();
    const slow = g.list = Promise.withResolvers();
    const listing = r.refreshContexts();
    g.active = 'B';
    g.epoch = 30;
    await r.refresh();
    await r.loadCatalogIndex();
    const beforeList = read();
    slow.resolve();
    await listing;
    const afterList = read();
    g.list = null;
    // B → A → B between receipts. Same physical B, different edit guard.
    const key = r.prototypeKey, cached = r.catalogIndex;
    g.epoch = 32;
    await r.refresh();
    await r.loadCatalogIndex();
    const aba = [key !== r.prototypeKey,cached === r.catalogIndex,...read()];
    const old = g.hold = Promise.withResolvers();
    r.clearCatalogCache();
    const readOld = r.loadCatalogIndex();
    await new Promise(resolve => queueMicrotask(resolve));
    g.hold = null;
    g.epoch = g.installs.B = 41;
    await r.refresh();
    await r.loadCatalogIndex();
    old.resolve();
    await readOld;
    const reinstalled = read();
    const preview = r.mechanicEnvironmentKey({project:1,target:{factory:2}});
    g.locale++;
    await r.refresh();
    await r.loadCatalogIndex();
    const translated = [preview === r.mechanicEnvironmentKey({project:1,target:{factory:2}}),...read()];
    return {initial,beforeList,afterList,aba,reinstalled,translated,reads:g.reads};
  });
  const B = ['B','B','B-8-0','B-8-0',30,30];
  assert.deepEqual(observed, {
    initial:['A','A','A-7-0','A-7-0',20,20],beforeList:B,afterList:B,
    aba:[true,true,'B','B','B-8-0','B-8-0',32,32],
    reinstalled:['B','B','B-41-0','B-41-0',41,41],
    translated:[true,'B','B','B-41-1','B-41-1',41,41],
    reads:['A-7-0','B-8-0','B-8-0','B-41-0','B-41-1'],
  });
  assert.deepEqual(errors, []);
  await page.close();
}
