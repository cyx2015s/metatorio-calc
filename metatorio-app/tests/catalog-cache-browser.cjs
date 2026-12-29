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
    const index = marker => ({context_id: 'test', qualities: ['normal'], names: {marker}, entries: []});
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
  console.log('Catalog cache passed: pending requests, context-bound equipment and safe module paste.');
}).catch(error => {console.error(error); process.exitCode = 1;});

async function checkColdInstall(browser, url) {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const projects = window.__layoutDocument.projects;
    for (const [id, context_id] of [[3,'slow'],[5,'missing'],[7,'live'],[9,'removed'],[11,'race']]) {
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
        const index = {...await invoke(cmd,args),context_id:id,names:{marker:id+'-'+game.installed[id]+'-'+n}};
        // Simulate replacement after the cold read, before the publication.
        if (id === 'test' && n === 1) game.installed.test = 12;
        if (id === 'slow' && n === 1) await new Promise(resolve => game.release = resolve);
        if (id === 'race' && n === 1) await new Promise(resolve => game.race = resolve);
        // The 'removed' store disappeared before the sync. No generation for it.
        return index;
      }
      if (cmd === 'dispatch') {
        // Selecting another project starts a recompute. Control whether
        // the resulting document refresh arrives before or after the index.
        if (args.message.action?.action?.solve) await game.solves.promise;
        else game.guards.push(args.expected);
        return {revision:0,changed:false,commands:[],created:{},history:{}};
      }
      return invoke(cmd,args);
    };
  });
  await page.goto(url);
  await page.evaluate(async () => { cold.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  await page.waitForFunction(() => cold.runtime.ready);
  const first = await page.evaluate(async () => {
    const r = cold.runtime;
    await Promise.all([r.loadCatalogIndex(),r.loadCatalogIndex(),r.refreshContexts()]);
    const scope = {project:1,factory:2};
    const observed = {marker:r.catalogIndex?.names.marker, reads:cold.loads.test,
      bases:cold.bases.slice(), preview:r.previewRequest(scope).context_generation};
    await r.setFactoryName('同一目录',scope);
    return {...observed,edit:cold.guards.at(-1).context_generation};
  });
  assert.deepEqual(first, {marker:'test-12-2',reads:2,bases:[null,0],preview:12,edit:12},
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
  assert.deepEqual(switched, {marker:'live-70-1',unrelated:0,selected:'slow-30-3',guard:30,bases:[0],reads:3});

  const offline = await page.evaluate(async () => {
    const r = cold.runtime, before = cold.bases.length;
    await r.selectProject(5);
    await new Promise(resolve => requestAnimationFrame(resolve));
    const failed = cold.bases.length - before;
    const scope = {project:5,factory:6};
    const preview = r.previewRequest(scope).context_generation;
    await r.setFactoryName('仍可编辑',scope);
    const guard = cold.guards.at(-1).context_generation;
    const start = cold.bases.length;
    await r.selectProject(9);
    const index = await r.loadCatalogIndex();
    await new Promise(resolve => requestAnimationFrame(resolve));
    return {failed,preview,guard,installed:index != null || r.catalogIndex != null,
      bases:cold.bases.slice(start),reads:cold.loads.removed};
  });
  assert.deepEqual(offline,{failed:0,preview:null,guard:105,installed:false,bases:[0],reads:1},
    'missing and removed stores retain offline guards and cannot drive a refresh loop');
  await page.evaluate(() => cold.solves.resolve());
  await page.waitForFunction(() => !cold.runtime.busy);
  assert.equal(await page.evaluate(() => cold.loads.removed),1,'unrelated solver replies do not retry a failed read');
  await page.evaluate(() => cold.runtime.selectProject(11));
  await page.waitForFunction(() => cold.race && cold.runtime.catalogIndex?.names.marker === 'race-110-2');
  const race = await page.evaluate(async () => {
    const before = cold.bases.length;
    cold.race();
    await new Promise(resolve => requestAnimationFrame(resolve));
    return [cold.loads.race,cold.bases.length - before,cold.runtime.catalogIndex.names.marker,
      cold.runtime.captureEdit(11).context_generation];
  });
  assert.deepEqual(race,[2,0,'race-110-2',110], 'the recompute already published the generation while the first read was pending');
  assert.deepEqual(errors,[]);
  await page.close();
}

async function checkModuleContext(page) {
  const initial = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const {createMechanicActions} = await import('/src/lib/mechanics/actions.ts');
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const game = window.__equipment = {runtime, slots:4, generation:1, opened:[], writes:0};
    window.__layoutDocument.projects[0].context_id = null;
    ipc.invoke = async (command, args) => {
      if (command === 'editor_facts' && args.kind.device === 'recipe') {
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
    game.actions = createMechanicActions(runtime, {project:1, factory:2}, {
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
    game.list = active => ({active, contexts: [active, ...(game.generation == null ? [] : ['test'])]
      .map(id => ({...sample, id, name:id, active:id === active}))});
    game.active = 'B';
    game.generation = null;
    game.machineRequests = 0;
    window.__layoutDocument.projects[0].context_id = 'test';
    ipc.invoke = async (command, args) => {
      if (command === 'list_contexts') return game.pendingList ?? game.list(game.active);
      if (command === 'editor_facts' && args.kind.device === 'recipe') game.machineRequests++;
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
    await runtime.refreshContexts();
    delayed.resolve(game.list('B'));
    failed.reject(Error('stale game list'));
    await Promise.all([first, second]);
    await picker.onSelect('speed-module-3', 'normal');
    return [runtime.activeContext.id, runtime.effectiveContextId, key === runtime.prototypeKey,
      game.machineRequests - requests, game.writes - writes];
  });
  assert.deepEqual(latest, ['C', 'test', true, 0, 1], 'unrelated active context changes keep pinned editors live');
}
