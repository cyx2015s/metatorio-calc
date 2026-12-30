const assert = require('node:assert/strict');
const {isDeepStrictEqual} = require('node:util');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession, peerEdit} = require('./edit-session.cjs');

const q = id => ({id, quality:'normal'});
const item = id => ({Item:q(id)});
const fluid = (name, temperature = 25) => ({Fluid:{name, temperature:[temperature, temperature]}});

function catalogs() {
  // The same two-input, two-output recipes and furnaces as the runtime and shell tests.
  const prototypes = structuredClone(require('../../crates/metatorio-data/tests/fixtures/ammonia-fluid-smelting.json'));
  Object.assign(prototypes.item, {'iron-ore':{}, 'iron-plate':{}});
  prototypes.recipe['dry-smelting'] = {
    enabled:true, categories:['smelting'], energy_required:1,
    ingredients:[{type:'item', name:'iron-ore', amount:1}],
    results:[{type:'item', name:'iron-plate', amount:1}],
  };
  const machines = prototypes['assembling-machine'];
  machines['fixed-furnace'] = {...machines['blast-furnace'], fixed_recipe:'reduce-copper-chloride'};
  const short = structuredClone(prototypes);
  const blast = short['assembling-machine']['blast-furnace'];
  const inlet = blast.fluid_boxes.find(box => box.production_type === 'input');
  blast.fluid_boxes = blast.fluid_boxes.filter(box => box !== inlet);
  return {prototypes, contexts:{short}, solve:true};
}

// Keep one order throughout. Only the selected recipe can supply any of its three terms.
const products = [item('iron-plate'), fluid('molten-iron', 1500), fluid('molten-copper', 1100)];
const sources = [item('iron-ore'), fluid('pure-iron-chloride'), fluid('pure-copper-chloride'), fluid('hydrogen')];
const factory = {
  id:2, name:'熔炼', settings:{planet:'nauvis'}, strict_source:true, strict_sink:false,
  mechanics:[{id:3, enabled:true, mechanic:{type:'recipe', recipe:q('dry-smelting'), machine:q('blast-furnace')}}],
  target_expressions:[{id:4, constant:525, terms:products.map((flow, i) => ({id:5+i, flow, coefficient:1}))}],
  external_inputs:[
    ...sources.map((flow, i) => ({id:8+i, flow, penalty:1})),
    {id:12, flow:'Electricity', penalty:0}, {id:13, flow:'Heat', penalty:0},
  ],
};

async function delivery(page, machine, product, materials, load) {
  await page.getByRole('button', {name:'更换机器：' + machine, exact:true}).waitFor();
  const {status, report} = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.recompute();
    return runtime.solve;
  });
  assert.equal(status.status, 'solved');
  assert.equal(status.mechanics.length, 1);
  const close = (value, expected) => assert.ok(Math.abs(value - expected) < 1e-7, value + ' != ' + expected);
  close(status.mechanics[0].amount, load);
  const delivered = report.boundary.filter(row => row.role === 'order' && Math.abs(row.amount) > 1e-7);
  assert.equal(delivered.length, 1);
  assert.deepEqual(delivered[0].resource.flow, product);
  close(delivered[0].amount, 525);
  const purchases = report.supplies.filter(row => row.resource.flow.Item || row.resource.flow.Fluid);
  assert.equal(purchases.length, materials.length);
  for (const [flow, amount] of materials) {
    const row = purchases.find(row => isDeepStrictEqual(row.resource.flow, flow));
    assert.ok(row, JSON.stringify({flow, purchases}));
    close(row.amount, amount);
  }
  const name = product.Item?.id ?? product.Fluid.name;
  await page.getByRole('region', {name:'输出流量'}).getByRole('button', {name})
    .getByText('+525/s', {exact:true}).waitFor();
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5225)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1600, height:1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await editSession(page, [{id:1, settings:{all_accessible:true, time_scale:'seconds'}, factories:[factory]}], catalogs());
  await page.goto(url);

  const machine = page.locator('.machine-button');
  const picker = page.getByRole('dialog', {name:'选择机器', exact:true});
  async function choices(...names) {
    await machine.click();
    await picker.getByRole('button', {name:names[0], exact:true}).waitFor();
    const shown = await picker.locator('.sg-items > button').evaluateAll(nodes => nodes.map(n => n.getAttribute('aria-label')));
    assert.deepEqual(shown.sort(), names.sort());
  }
  async function selectRecipe(name) {
    await page.locator('[data-component="recipe"]').click();
    const recipes = page.getByRole('dialog', {name:/^选择配方/});
    await recipes.getByRole('button', {name, exact:true}).click();
  }

  await choices('electric-furnace', 'stone-furnace', 'steel-furnace', 'blast-furnace');
  await picker.getByRole('button', {name:'electric-furnace', exact:true}).click();
  await delivery(page, 'electric-furnace', item('iron-plate'), [[item('iron-ore'), 525]], 262.5);

  // One blast furnace runs three cycles per second. The copper-only furnace
  // has exactly the same ports, but may not be substituted for an iron order.
  await selectRecipe('reduce-iron-chloride');
  await delivery(page, 'blast-furnace', fluid('molten-iron', 1500),
    [[fluid('pure-iron-chloride'), 480], [fluid('hydrogen'), 600]], 1);
  await choices('blast-furnace');
  await page.keyboard.press('Escape');

  await peerEdit(page, {scope:'project', action:{project:1, action:{'set-context':{context:'short'}}}});
  await machine.click();
  await page.getByText('当前配置下没有可用的制造机', {exact:true}).waitFor();
  assert.equal(await picker.count(), 0, 'an empty result must not expose the unfiltered catalog');

  await selectRecipe('reduce-copper-chloride');
  await delivery(page, 'fixed-furnace', fluid('molten-copper', 1100),
    [[fluid('pure-copper-chloride'), 480], [fluid('hydrogen'), 600]], 1);
  await choices('fixed-furnace');
  await page.keyboard.press('Escape');
  assert.deepEqual(errors, []);
  console.log('Recipe fluid inputs: dry smelting, automatic pairing, missing inlet and dedicated furnace delivery passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });
