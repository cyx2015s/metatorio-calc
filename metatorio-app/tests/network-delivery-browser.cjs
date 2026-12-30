// The desktop session owns the catalog, physical previews, edits and solved
// purchases. Read the two directions actually drawn on the Cytoscape canvas.
const assert = require('node:assert/strict');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession} = require('./edit-session.cjs');

const q = id => ({id, quality:'normal'});
const item = id => ({Item:q(id)});

function order(product, material, mechanics) {
  return [{
    id:1, settings:{all_accessible:true, time_scale:'minutes'},
    factories:[{id:2, settings:{planet:'nauvis'}, strict_source:true, mechanics,
      targets:[{id:3, flow:item(product), amount:2/60}],
      external_inputs:[
        {id:4, flow:item(material), penalty:1},
        {id:5, flow:'Electricity', penalty:0},
      ],
    }],
  }];
}

async function delivery(page, perMinute, machines, purchase, rates) {
  await page.waitForFunction(async count => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    return !runtime.busy && Math.abs(runtime.selectedScope?.targets[0].amount * 60 - count) < 1e-8;
  }, perMinute);
  const {status, report} = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.recompute();
    return runtime.solve;
  });
  assert.equal(status.status, 'solved');
  assert.equal(status.mechanics.length, 1);
  assert.ok(Math.abs(status.mechanics[0].amount - machines) < 1e-8, JSON.stringify(status.mechanics));
  const items = report.supplies.filter(t => t.resource.flow.Item);
  assert.deepEqual(items.map(t => t.resource.flow.Item.id), [purchase[0]]);
  assert.ok(Math.abs(items[0].amount * 60 - purchase[1]) < 1e-8, JSON.stringify(items));

  const canvas = page.locator('[data-network-ready="true"] .network-canvas');
  const actual = await canvas.evaluate(async (element, names) => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const cy = element._cyreg.cy;
    return Object.fromEntries(names.map(name => {
      const label = runtime.localizedName('item', name);
      const port = cy.nodes('[kind="flow"]').filter(n => n.data('label').split('\n')[0] === label);
      if (port.length !== 1) throw Error(`Expected one ${label} node, found ${port.length}`);
      const inputs = port.outgoers('edge[kind="flow"]').filter(e => e.target().data('kind') === 'mechanic');
      const outputs = port.incomers('edge[kind="flow"]').filter(e => e.source().data('kind') === 'mechanic');
      return [name, [inputs.map(e => e.data('label')), outputs.map(e => e.data('label'))]];
    }));
  }, Object.keys(rates));
  assert.deepEqual(actual, rates);
}

async function cardPorts(page, id, consumed, produced) {
  const name = await page.evaluate(async id => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    return runtime.localizedName('item', id);
  }, id);
  const lane = side => page.getByRole('region', {name:side + '流量'}).getByRole('button', {name});
  const input = lane('输入'), output = lane('输出');
  await input.getByText(`-${consumed}/min`, {exact:true}).waitFor();
  await output.getByText(`+${produced}/min`, {exact:true}).waitFor();
  return {name, input, output};
}

async function locateOutput(page, {name, output}) {
  await output.click();
  await page.getByRole('menuitem', {name:'在网络中定位'}).click();
  const details = page.getByRole('dialog', {name:'网络对象详情'});
  await details.getByText(name, {exact:true}).waitFor();
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5378)}, async (browser, url) => {
  const errors = [];
  const open = async (projects, options) => {
    const page = await browser.newPage({viewport:{width:1600, height:1000}});
    page.on('pageerror', error => errors.push(String(error)));
    await editSession(page, projects, {catalog:true, solve:true, ...options});
    await page.goto(url, {timeout:60000});
    return page;
  };
  const network = page => page.getByRole('button', {name:'网络', exact:true}).click();

  const enrichment = await open(order('uranium-235', 'uranium-238', [{
    id:6, enabled:true, mechanic:{type:'recipe',
      recipe:q('kovarex-enrichment-process'), machine:q('centrifuge')},
  }]));
  const target = enrichment.locator('.targets-panel [aria-label="目标数量"]');
  await target.waitFor();
  await network(enrichment);
  // Each minute one centrifuge takes 40 + 5, returns 41 + 2, and only
  // needs three new units of uranium-238 for one extra uranium-235.
  const check = n => delivery(enrichment, n, n, ['uranium-238', 3*n], {
    'uranium-235':[[`${40*n}/min`], [`${41*n}/min`]],
    'uranium-238':[[`${5*n}/min`], [`${2*n}/min`]],
  });
  await check(2);
  await target.fill('3');
  await target.press('Enter');
  await check(3);
  await enrichment.getByRole('button', {name:'列表', exact:true}).click();
  await cardPorts(enrichment, 'uranium-235', 120, 123);
  const depleted = await cardPorts(enrichment, 'uranium-238', 15, 6);
  await locateOutput(enrichment, depleted);
  await enrichment.getByRole('button', {name:'撤销', exact:true}).click();
  await check(2);
  await enrichment.close();

  // Use the author's actual picker and installation. Every hanger returns,
  // so there is no hanger purchase or net coefficient to infer these edges from.
  const bath = await open(order('plated', 'blank', []), {platingRacks:1});
  await bath.locator('[data-guide="manual"]').click();
  await bath.getByRole('button', {name:/^生产方式 · /}).click();
  await bath.locator('.picker .choice').filter({hasText:'电流 4 档'}).click();
  await bath.locator('[data-mechanic-id]').waitFor();
  await network(bath);
  await delivery(bath, 2, 2/60, ['blank', 2], {
    blank:[['2/min'], []], plated:[[], ['2/min']], hanger:[['4/min'], ['4/min']],
  });
  await bath.getByRole('button', {name:'列表', exact:true}).click();
  const hanger = await cardPorts(bath, 'hanger', 4, 4);
  await hanger.input.click();
  await bath.getByRole('menuitem', {name:'筛选消耗机制'}).click();
  const filter = bath.getByRole('region', {name:'机制流筛选'});
  const choose = side => filter.getByRole('button', {name:`选择${side}对象`, exact:true});
  await choose('产出').click();
  await filter.getByRole('button', {name:hanger.name, exact:true}).click();
  for (const side of ['消耗','产出']) await choose(side).getByText(hanger.name, {exact:true}).waitFor();
  await filter.getByText('显示 1 / 1 个机制', {exact:true}).waitFor();
  await locateOutput(bath, hanger);
  await bath.close();
  assert.deepEqual(errors, []);
  console.log('Cards, filters and solved networks retain gross enrichment and hanger rates across edits and undo.');
}).catch(error => { console.error(error); process.exitCode = 1; });
