const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5228)}, async (browser, url) => {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}}), errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const p = window.__layoutDocument.projects[0];
    const located = (i, name) => ({location: {kind: 'planet', name}, flow: {Entity: {id: `source-${i}`, quality:'normal'}}});
    const sources = Array.from({length: 300}, (_, i) => [located(i, 'nauvis'), located(i, 'fulgora')]).flat();
    p.scopes.push({id: {universe: 9}, name: 'Large sources', mechanics: [], target_expressions: [],
      targets:[{id:10, ...located(0, 'fulgora'), amount:0}],
      external_inputs: Array.from({length: 300}, (_, i) => ({id: i + 100, ...located(i, 'nauvis'),
        penalty: i === 0 ? 0 : i === 1 ? 1e12 : 1})), strict_source: true, strict_sink: false});
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__sourceReads = 0; window.__sourceRequests = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      if (command === 'natural_sources') {
        const {request} = args;
        if (request.scope.factory === p.scopes[0].id.factory) return [];
        window.__sourceRequests.push(request);
        // Observe work on the actual rows, independent of how a key is encoded.
        const rows = structuredClone(sources);
        for (const {location} of rows) {
          const name = location.name;
          Object.defineProperty(location, 'name', {enumerable:true, get() {
            window.__sourceReads++;
            return name;
          }});
        }
        return rows;
      }
      if (command === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:{universe:9},revision:0, project: 1, status: {status: 'solved', cost: 0, mechanics: [], flows: []}};
      return invoke(command, args);
    };
  });
  await page.goto(url); await page.locator('.mech-card').first().waitFor();
  await page.getByRole('button', {name: '列表', exact: true}).click();
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.__runtime = runtime;
    window.__sourceReads = 0;
    await runtime.selectScope({project:1,target:{universe:9}});
  });
  const implicit = page.locator('.inputs-panel .implicit');
  await waitFor(async () => await implicit.count() === 300);
  const initialReads = await page.evaluate(() => window.__sourceReads);
  assert.ok((await implicit.first().textContent()).includes('source-0'));
  const visible = () => page.evaluate(() => Object.fromEntries(window.__runtime.implicitSources.map(
    row => [row.flow.Entity.id, row.location.name])));
  const expected = Object.fromEntries(Array.from({length:300}, (_, i) => ['source-' + i, 'fulgora']));
  assert.deepEqual(await visible(), expected, 'explicit zero and high prices both mask only their own planet');
  assert.deepEqual(await page.evaluate(() => window.__sourceRequests), [
    {session:'browser', project:1, scope:{universe:9}, revision:0, context_generation:null},
  ]);
  const metrics = await page.evaluate(async () => {
    const runtime = window.__runtime, requests = window.__sourceRequests;
    const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    let before = requests.length;
    await runtime.setTimeScale('hours'); await paint();
    await runtime.setProjectName('Renamed'); await paint();
    const project = window.__layoutDocument.projects[0];
    project.scopes[1].external_inputs.reverse();
    window.__layoutEdits.publishChange(project);
    await runtime.refresh(); await paint();
    const displayReads = requests.length - before;
    before = requests.length;
    await runtime.setValue({ field: 'mining_productivity', value: 0.5 }); await paint();
    const numericRequests = requests.length - before;
    before = requests.length;
    runtime.clearMechanicFlowCache(); await paint();
    return {displayReads, numericRequests, reloadRequests: requests.length - before};
  });
  console.log(JSON.stringify({initialReads, ...metrics}));
  assert.ok(initialReads >= 600 && initialReads < 30000, `expected linear matching, observed ${initialReads} reads`);
  assert.deepEqual(metrics, {displayReads: 0, numericRequests: 1, reloadRequests: 1});
  assert.equal(await implicit.count(), 300, 'same flow on another planet stays implicit');
  await page.evaluate(async () => {
    const r = window.__runtime, input = r.selectedScope.external_inputs.find(row => row.id === 100);
    await r.setExternalInputFlow(input.id, input.flow, {project:1, target:{universe:9}}, r.captureEdit(1),
      {kind:'planet', name:'fulgora'});
  });
  expected['source-0'] = 'nauvis';
  await waitFor(() => page.evaluate(() => !window.__runtime.sourcesPending));
  assert.deepEqual(await visible(), expected, 'moving the zero-price override reveals its former site');
  assert.equal(await implicit.count(), 300);
  assert.deepEqual(errors, []);
  console.log('Universe sources passed: linear matching, display/order reuse, physical invalidation and explicit context reload.');
}).catch(error => {console.error(error); process.exitCode = 1;});
