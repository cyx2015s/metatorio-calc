const assert = require('node:assert/strict');
const {isDeepStrictEqual} = require('node:util');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession} = require('./edit-session.cjs');

const rare = id => ({id, quality:'rare'});
const fluid = (name, t) => ({Fluid:{name, temperature:[t, t]}});
const plasma = t => fluid('fusion-plasma', t);
const cold = fluid('fluoroketone-cold', -150);
const hot = fluid('fluoroketone-hot', 180);
const cell = {Item:{id:'fusion-power-cell', quality:'normal'}};

// Open the saved activities. Subsequent edits and previews use the desktop row projection.
const factory = {
  id:2, name:'聚变', settings:{planet:'nauvis'}, strict_source:true, strict_sink:false,
  mechanics:[
    {id:3, enabled:true, mechanic:{type:'fusion-reactor', reactor:rare('fusion-reactor'), neighbours:null, fuel:null}},
    {id:4, enabled:true, mechanic:{type:'fusion-generator', generator:rare('fusion-generator'), temperature:4e6}},
  ],
  external_inputs:[{id:6, flow:cell, penalty:1}, {id:7, flow:cold, penalty:1}],
  targets:[{id:5, flow:'Electricity', amount:950e6}],
};

function close(value, expected) {
  assert.ok(Number.isFinite(value) && Math.abs(value - expected) < 1e-8 * Math.max(1, Math.abs(expected)),
    `${value} != ${expected}`);
}

function rate(rows, flow, expected) {
  const matches = rows.filter(row => isDeepStrictEqual(row.flow, flow));
  assert.equal(matches.length, 1, JSON.stringify({flow, rows}));
  close(matches[0].amount, expected);
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5222)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1600, height:1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await editSession(page, [{
    id:1, settings:{all_accessible:true, time_scale:'seconds', quality_limit:'rare', reactor_neighbours:{'fusion-reactor':5}},
    factories:[factory],
  }], {catalog:true, solve:true});
  await page.goto(url);
  const reactor = page.locator('[data-mechanic-editor="3"]');
  const generator = page.locator('[data-mechanic-editor="4"]');
  await generator.waitFor();
  assert.equal(await page.locator('.mech-card').count(), 2);
  await page.evaluate(async () => { window.editor = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  const preview = id => page.evaluate(async id => {
    const row = window.editor.selectedFactory.mechanics.find(row => row.id === id);
    const result = await window.editor.loadMechanicPreview({project:1, target:{factory:2}}, row);
    return result.flows;
  }, id);

  await page.getByRole('button', {name:/添加机制/}).click();
  const add = page.getByRole('dialog', {name:'选择要添加的机制'});
  await add.getByRole('button', {name:'聚变反应堆', exact:true}).waitFor();
  await add.getByRole('button', {name:'聚变发电机', exact:true}).waitFor();
  await page.mouse.click(1, 1);
  await add.waitFor({state:'hidden'});

  // Neighbours change the plasma temperature, not the rare reactor's throughput.
  rate(await preview(3), plasma(6e6), 6.4);
  await reactor.getByRole('button', {name:/相邻 5/}).click();
  const neighbours = page.getByLabel('反应堆邻居数');
  await neighbours.fill('4');
  await neighbours.press('Tab');
  await page.waitForFunction(() => window.editor.selectedFactory.mechanics[0].mechanic.neighbours === 4);
  rate(await preview(3), plasma(5e6), 6.4);
  await neighbours.fill('');
  await neighbours.press('Tab');
  await page.waitForFunction(() => window.editor.selectedFactory.mechanics[0].mechanic.neighbours === null);
  rate(await preview(3), plasma(6e6), 6.4);

  await page.getByRole('button', {name:'燃料：自动', exact:true}).click();
  const fuels = page.getByRole('dialog', {name:'选择燃料', exact:true});
  const cellName = await page.evaluate(() => window.editor.localizedName('item', 'fusion-power-cell'));
  const choice = fuels.getByRole('button', {name:cellName, exact:true});
  await choice.waitFor();
  assert.equal(await fuels.locator('.sg-items > button').count(), 1);
  await choice.dblclick();
  await page.waitForFunction(() => window.editor.selectedFactory.mechanics[0].mechanic.fuel?.item.id === 'fusion-power-cell');
  const burning = await preview(3);
  rate(burning, cell, -0.004);
  rate(burning, cold, -6.4);
  rate(burning, plasma(6e6), 6.4);
  rate(burning, 'Electricity', -10e6);
  await page.keyboard.press('Escape');

  // The generator stays at its 80 MW limit and returns only the fluid actually consumed.
  function generation(flows, temperature, amount) {
    rate(flows, plasma(temperature), -amount);
    rate(flows, hot, amount);
    rate(flows, 'Electricity', 80e6);
  }
  generation(await preview(4), 4e6, 0.8);
  await generator.getByRole('button', {name:/参数/}).click();
  const inlet = page.getByLabel('聚变发电机输入温度');
  await inlet.fill('6000000');
  await inlet.press('Tab');
  await page.waitForFunction(() => window.editor.selectedFactory.mechanics[1].mechanic.input === 6e6);
  generation(await preview(4), 6e6, 8/15);
  await page.keyboard.press('Escape');

  // 12 generators produce 960 MW gross, leaving 950 MW after sustaining one reactor.
  const {status, report} = await page.evaluate(async () => {
    await window.editor.recompute();
    return window.editor.solve;
  });
  assert.equal(status.status, 'solved');
  assert.equal(status.mechanics.length, 2);
  close(status.mechanics.find(row => row.mechanic === 3).amount, 1);
  close(status.mechanics.find(row => row.mechanic === 4).amount, 12);
  const purchases = report.supplies.map(row => ({flow:row.resource.flow, amount:row.amount}));
  rate(purchases, cell, 0.004);
  rate(purchases, cold, 6.4);
  rate(report.boundary.filter(row => row.role === 'order').map(row => ({flow:row.resource.flow, amount:row.amount})),
    'Electricity', 950e6);

  await page.getByRole('button', {name:'网络', exact:true}).click();
  const graph = page.getByRole('region', {name:'机制网络视图'});
  await graph.getByLabel('折叠中间流').uncheck();
  // Only one fluid is both discharged by a machine and fed to another.
  // Follow its edges into the actual editor. A matching label elsewhere
  // in the graph cannot substitute for either endpoint or its identity.
  const canvas = graph.locator('.network-canvas');
  await page.locator('[data-network-ready="true"] .network-canvas').waitFor();
  const link = await canvas.evaluate(el => {
    const cy = el._cyreg.cy;
    const devices = cy.nodes('[kind="mechanic"]');
    const quality = window.editor.localizedName('quality', 'rare');
    const links = cy.nodes('[fluid]').filter(n =>
      n.incomers('node[kind="mechanic"]').length && n.outgoers('node[kind="mechanic"]').length);
    return {
      devices:devices.map(n => ({rare:n.data('label').includes(quality), active:!n.data('unused')})),
      fluids:links.map(n => n.data('label')),
      input:links.incomers('edge').map(e => e.id()),
      output:links.outgoers('edge').map(e => e.id()),
    };
  });
  assert.deepEqual(link.devices, [{rare:true, active:true}, {rare:true, active:true}]);
  assert.equal(link.fluids.length, 1);
  assert.match(link.fluids[0], /6000000℃/);
  for (const [edges, id] of [[link.input, 3], [link.output, 4]]) {
    assert.equal(edges.length, 1);
    await canvas.evaluate((el, edge) => { el._cyreg.cy.getElementById(edge).emit('tap'); }, edges[0]);
    const contribution = graph.getByRole('group', {name:'关系贡献机制'});
    const source = contribution.locator(`[data-mechanic-id="${id}"]`);
    await source.waitFor();
    assert.equal(await contribution.getByRole('button').count(), 1);
    assert.match(await source.innerText(), /6\.4\/s/);
    await source.click();
    await graph.locator(`[data-mechanic-editor="${id}"]`).waitFor();
  }
  assert.deepEqual(errors, []);
  console.log('Fusion browser passed: inherited temperatures, fuel, 950 MW net delivery and the solved plasma circuit.');
}).catch(error => { console.error(error); process.exitCode = 1; });
