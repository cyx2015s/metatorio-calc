const assert = require('node:assert/strict');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession} = require('./edit-session.cjs');

// The launch_modes order: two 500 g payloads make four science packs.
// Each launch pays for the whole rocket, including any unused lift.
const q = id => ({id, quality:'normal'});
const byWeight = lift_weight => ({launch_to_space_platforms:true, lift_weight});
const weight = 'RocketWeightCapacity', slots = 'RocketSlotCapacity';
const prototypes = {
  ...require('../../tests/support/launch.json'),
  'rocket-silo':{
    undersized:byWeight(499), small:byWeight(500), large:byWeight(1200),
    stacked:{launch_to_space_platforms:false, to_be_inserted_to_rocket_inventory_size:2},
  },
};
const factory = {
  id:2, settings:{planet:'nauvis'}, strict_source:true,
  mechanics:[{id:3, enabled:true, mechanic:{type:'item-launch', item:q('payload'), launch:'weight'}}],
  targets:[{id:4, flow:{Item:q('science')}, amount:4}],
  external_inputs:[
    {id:5, flow:{Item:q('payload')}, penalty:3},
    {id:6, flow:weight, penalty:0.01},
    {id:7, flow:slots, penalty:1},
  ],
};

withBrowser({port:Number(process.env.UI_TEST_PORT || 5382)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1360, height:860}});
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await editSession(page, [{id:1, settings:{all_accessible:true}, factories:[factory]}], {prototypes, solve:true});
  await page.goto(url);

  const menu = page.locator('.mech-card .settings-button');
  const dialog = page.getByRole('dialog', {name:'发射设置'});
  const choose = name => dialog.getByRole('button', {name, exact:true});
  async function delivery(label, launches, port, capacity) {
    await menu.filter({hasText:label}).waitFor();
    const {status, report} = await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.recompute();
      return runtime.solve;
    });
    assert.equal(status.status, 'solved');
    assert.equal(status.mechanics.length, 1);
    const close = (value, expected) => assert.ok(Math.abs(value - expected) < 1e-7, value + ' != ' + expected);
    close(status.mechanics[0].amount, launches);
    close(report.boundary.find(t => t.role === 'order' && t.resource.flow.Item?.id === 'science')?.amount, 4);
    assert.equal(report.supplies.length, 2);
    close(report.supplies.find(t => t.resource.flow.Item?.id === 'payload')?.amount, 2);
    close(report.supplies.find(t => t.resource.flow === port)?.amount, capacity);
  }

  await menu.filter({hasText:'按重量'}).click();
  await choose('stacked').waitFor();
  assert.equal(await choose('undersized').count(), 0);
  await choose('small').click();
  await dialog.getByRole('button', {name:'small', pressed:true}).waitFor();
  await delivery('small', 2, weight, 1000);
  await choose('按堆叠槽位').click();
  await delivery('按槽位', 1, slots, 2);
  await choose('large').click();
  await delivery('large', 1, weight, 1200);
  await choose('按重量').click();
  // Automatic weight mode prefers the fully occupied small rocket.
  await delivery('按重量', 2, weight, 1000);
  await page.keyboard.press('Escape');
  await page.keyboard.press('Control+z');
  await delivery('large', 1, weight, 1200);
  assert.deepEqual(errors, []);
  console.log('Launch choices: compatible silos, whole-batch purchases, automatic modes and undo passed.');
}).catch(error => {console.error(error); process.exitCode=1;});
