const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

// Exercise the actual Svelte projections with controlled IPC receipts. Reuse
// exactly the same physical row and revision while only the fuel mix changes.
withBrowser({port: Number(process.env.UI_TEST_PORT || 5371)}, async (browser, url) => {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 2);
  await page.addInitScript(() => {
    const p = window.__layoutDocument.projects[0], f = p.scopes[0];
    const location = {kind: 'planet', name: 'nauvis'}, air = {Pollution: {name: 'pollution'}};
    f.mechanics[1].mechanic = {type: 'item-fuel', item: {id: 'coal', quality: 'normal'}};
    p.scopes.push({id: 12, discover_sites:true, settings:{location:null,surface:null}, name: '燃料复核', strict_source: f.strict_source, strict_sink: f.strict_sink,
      targets: [], external_inputs: [], target_expressions: [], mechanics: f.mechanics.map(row => ({
      ...row, location,
    }))});
    const mix = (amount, delta, site = null) => ({mechanic: 1, amount, cost: 9,
      fuel_draws: delta ? [{source: 2, watts: 150000 * delta, emission_delta: [{resource: {flow: air, location: site}, amount: delta}]}] : []});
    window.__expandRow = async ({mechanic}) => mechanic === 1 ? [[air, 0.2]] : [];
    const ipc = window.__TAURI_INTERNALS__, {transformCallback, invoke} = ipc;
    const callbacks = new Map();
    ipc.transformCallback = (fn, once) => {
      const id = transformCallback(fn, once);
      callbacks.set(id, fn);
      return id;
    };
    ipc.invoke = async (command, args = {}) => {
      if (command === 'plugin:event|listen' && args.event === 'solve-result') {
        window.__publish = delta => callbacks.get(args.handler)({payload: {
          session: 'browser',scope:f.id,project:p.id,revision:0,status: {status: 'solved',
            cost: 18, mechanics: [mix(2, delta)], flows: [{resource: {flow: air, location: null}, amount: 0.4 + delta}],
          },
        }});
        return 901;
      }
      if (command === 'solve_scope' && args.target === 12) return {session:'browser',scope:args.target,
        project: p.id, revision: 0, status: {status: 'solved', cost: 9,
          mechanics: [{...mix(1, 0.5, location), location}], flows: [{resource: {flow: air, location}, amount: 0.7}]},
      };
      if (command === 'mechanic_preview_batch' && args.request.scope === 12) {
        return args.rows.map(([, id]) => ({id, flows: id === 1 ? [[{location,flow:air},0.2]] : []}));
      }
      return invoke(command, args);
    };
  });

  await page.goto(url);
  const chip = page.locator('.mech-card[data-mechanic-id="1"] .flow-chip:has([data-flow-kind="Pollution"])');
  const cardRate = value => chip.getByText(value, {exact: true}).waitFor();
  await cardRate('+12/min');
  await page.evaluate(() => window.__publish(0.2));
  await cardRate('+36/min');
  await page.getByRole('button', {name: '网络', exact: true}).click();
  const graph = page.getByRole('region', {name: '机制网络视图', exact: true});
  const toggle = graph.getByRole('checkbox', {name: '能量与污染'});
  await toggle.check();
  const labels = () => graph.locator('.network-canvas').evaluate(el =>
    el._cyreg?.cy?.edges('[kind="flow"]').map(edge => edge.data('label')) ?? []);
  const rate = value => waitFor(async () => await graph.getAttribute('data-network-ready') === 'true' &&
    (await labels()).includes(value), 600);
  await rate('36/min');
  const reads = () => page.evaluate(() => window.__layoutCalls.filter(c => c.command === 'fixture:expand').length);
  const before = await reads();
  await page.evaluate(() => window.__publish(0));
  await rate('24/min');
  assert.equal(await reads(), before, 'changing the allocation must not invalidate unit previews');
  await page.getByRole('button', {name: '列表', exact: true}).click();
  await cardRate('+24/min');
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.selectScope({project:1,target:12});
  });
  await cardRate('+42/min');
  assert.deepEqual(errors, []);
  console.log('Fuel allocations passed: card, graph, neutral replay and same-ID universe.');
}).catch(error => {console.error(error); process.exitCode = 1;});
