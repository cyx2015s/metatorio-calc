const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: 5224 }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 160);
  await page.addInitScript(() => {
    const doc = window.__layoutDocument, p = doc.projects[0];
    p.scopes.push({ ...structuredClone(p.scopes[0]), id: 3, name: 'empty', mechanics: [] });
    p.scopes.push({ id: 9, discover_sites:true, settings:{location:null,surface:null}, name: 'universe', mechanics: [], targets: [], external_inputs: [], target_expressions: [], strict_source: true, strict_sink: false });
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__sourceCalls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
      if (command === 'sync_document') {
        const publication = await invoke(command, args);
        if (!window.__delayDocument) return publication;
        const signal = window.__delayDocument;
        window.__delayDocument = null;
        return new Promise(resolve => signal(() => resolve(publication)));
      }
      if (command === 'natural_sources') {
        window.__sourceCalls.push(args.request);
        if (!window.__pendingSources) return [];
        return new Promise((resolve, reject) => window.__pendingSources.push({request:args.request, resolve, reject}));
      }
      if (command === 'solve_scope') throw Error('The source picker must work without a solution');
      return invoke(command, args);
    };
  });
  await page.goto(url);
  await page.locator('.mech-card').first().waitFor();
  await waitFor(async () => (await page.locator('.flow-chip').count()) > 0);
  const result = await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const flows = () => window.__layoutCalls.filter(c => c.command === 'fixture:expand').length;
    const before = runtime.document, scopes = runtime.selectedProject.scopes, mechanics = runtime.selectedScope.mechanics;
    const solve = runtime.solve;
    const reads = window.__sourceCalls.length;
    let count = flows();
    await runtime.setProjectName('renamed'); await paint();
    const name = { same: scopes === runtime.selectedProject.scopes, solve: solve === runtime.solve, flows: flows() - count };
    count = flows();
    await runtime.setTimeScale('hours'); await paint();
    const display = { same: mechanics === runtime.selectedScope.mechanics, flows: flows() - count };
    count = flows();
    await runtime.setValue({ field: 'mining_productivity', value: 0.5 }); await paint();
    const numeric = { same: mechanics === runtime.selectedScope.mechanics, invalidated: runtime.solve === null, flows: flows() - count };
    count = flows();
    runtime.clearMechanicFlowCache(); await paint();
    const reload = flows() - count;
    const oldValue = before.projects[0].settings.mining_productivity;
    // One changed mechanic replaces its path, retaining siblings and the empty factory.
    const previous = runtime.selectedScope.mechanics;
    const project = window.__layoutDocument.projects[0];
    project.scopes[0].mechanics[0].mechanic.recipe.id = 'steel-plate';
    window.__layoutEdits.publishChange(project, [project.scopes[0]]);
    await runtime.refresh(); await paint();
    const changed = { array: previous !== runtime.selectedScope.mechanics,
      entry: previous[0] !== runtime.selectedScope.mechanics[0], sibling: previous[1] === runtime.selectedScope.mechanics[1],
      factory: scopes[1] === runtime.selectedProject.scopes[1] };
    // A superseded refresh cannot publish its older snapshot.
    const hold = () => new Promise(resolve => { window.__delayDocument = resolve; });
    const original = runtime.selectedProject.name;
    const paused = hold();
    project.name = 'superseded';
    window.__layoutEdits.publishChange(project);
    const first = runtime.refresh();
    const release = await paused;
    const queued = hold();
    project.name = 'latest';
    window.__layoutEdits.publishChange(project);
    const second = runtime.refresh();
    release();
    const finish = await queued;
    const skipped = runtime.selectedProject.name === original;
    finish();
    await Promise.all([first, second]);
    return { name, display, numeric, reload, oldValue, changed, skipped, latest: runtime.selectedProject.name,
      sourceReads:window.__sourceCalls.length - reads };
  });
  assert.deepEqual(result.name, { same: true, solve: true, flows: 0 });
  assert.deepEqual(result.display, { same: true, flows: 0 });
  assert.equal(result.numeric.same, true);
  assert.equal(result.numeric.invalidated, true);
  assert.ok(result.numeric.flows > 0, 'numerical changes still reload visible coefficients');
  assert.ok(result.reload > 0, 'context cache invalidation still reloads visible coefficients');
  assert.equal(result.oldValue, 0, 'published snapshots are not mutated');
  assert.deepEqual(result.changed, { array: true, entry: true, sibling: true, factory: true });
  assert.ok(result.skipped, 'the first response was never visible');
  assert.equal(result.latest, 'latest');
  assert.equal(result.sourceReads, 1, 'only the explicit context reload needs fresh ordinary sources');

  const sources = await page.evaluate(async () => {
    const {runtime:r} = await import('/src/lib/runtime/store.svelte.ts');
    const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const pending = window.__pendingSources = [];
    const state = () => [pending.length, r.sourcesPending, !!r.sourceError,
      r.implicitSources.map(row => [row.location ?? null, row.flow.Entity.id])];
    const ore = id => ({Entity:{id,quality:'normal'}});
    const project = window.__layoutDocument.projects[0], factory = project.scopes[0];

    // While an ordinary read is in flight, another editor changes the planet
    // and undoes it before the UI sees either publication. The final document
    // is identical but a read made against the intermediate site is obsolete.
    r.clearMechanicFlowCache();
    await paint();
    const original = factory.settings.location;
    for (const site of [{kind:'planet',name:'vulcanus'},original]) {
      factory.settings.location = site;
      window.__layoutEdits.publishChange(project, [factory]);
    }
    await r.refresh();
    await paint();
    if (pending.length !== 2) throw Error('expected a new read after the two site edits');
    pending[0].resolve([{location:null, flow:ore('old-site')}]);
    await paint();
    const afterLateSite = state();
    pending[1].resolve([{location:null, flow:ore('iron-ore')}]);
    await paint();
    const active = state();
    const added = await r.addExternalInputFlow({flow:ore('iron-ore'),location:null}, 0);
    await paint();
    const priced = state();
    await r.removeExternalInput(added.created.external_inputs[0]);
    await paint();
    const restored = state();

    // An old failure must not end the new read or suppress a successful
    // empty result. A display-only refresh must keep that empty result.
    await r.selectScope({project:1,target:9});
    await paint();
    await r.setValue({field:'mining_productivity',value:1});
    await paint();
    if (pending.length !== 4) throw Error('expected a new universe read after changing productivity');
    pending[2].reject('old failure');
    await paint();
    const afterLateFailure = state();
    pending[3].resolve([]);
    await paint();
    await r.refresh();
    await paint();
    return {afterLateSite, active, priced, restored, afterLateFailure, empty:state(),
      requests:pending.map(({request}) => request)};
  });
  assert.deepEqual(sources.afterLateSite, [2,true,false,[]]);
  assert.deepEqual(sources.active, [2,false,false,[[null,'iron-ore']]]);
  assert.deepEqual(sources.priced, [2,false,false,[]]);
  assert.deepEqual(sources.restored, sources.active);
  assert.deepEqual(sources.afterLateFailure, [4,true,false,[]]);
  assert.deepEqual(sources.empty, [4,false,false,[]]);
  const base = sources.requests[0].revision;
  assert.deepEqual(sources.requests, [0,2,4,5].map((offset, i) => ({
    session:'browser', project:1, scope:i < 2 ? 2 : 9,
    revision:base+offset, context_generation:null,
  })));
  assert.deepEqual(errors, []);
  console.log('Project edit regression passed: shared identities, display-only reuse, physical invalidation, context reload, immutable old snapshots, stale refresh isolation and preview failure ownership.');
}).catch(error => { console.error(error); process.exitCode = 1; });
