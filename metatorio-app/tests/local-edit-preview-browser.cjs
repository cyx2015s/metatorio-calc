// Rust owns the catalog, trials, guarded writes and undo history. Delay either
// side of a trial to exercise the WebView while another editor is active.
const assert = require('node:assert/strict');
const {withBrowser} = require('./browser-harness.cjs');
const {editSession, peerEdit} = require('./edit-session.cjs');

const normal = id => ({id, quality:'normal'});
const item = id => ({Item:normal(id)});
const assembler = module_slots => ({
  crafting_categories:['crafting'], crafting_speed:1, module_slots,
  allowed_effects:['speed','productivity'], energy_source:{type:'void'},
});
const craft = name => ({
  enabled:true, energy_required:1, allow_speed:true, allow_productivity:name === 'iron-gear-wheel',
  ingredients:[{type:'item', name:'iron-plate', amount:2}], results:[{type:'item', name, amount:1}],
});
const ore = result => ({category:'basic-solid', minable:{mining_time:1, result}});
const prototypes = {
  planet:{nauvis:{}}, quality:{normal:{level:0, next:'rare'}, rare:{level:2}},
  item:{'iron-gear-wheel':{}, 'iron-plate':{}, 'transport-belt':{}, 'iron-ore':{}, coal:{}},
  module:{
    'speed-module-3':{category:'speed', effect:{speed:0.5}},
    'productivity-module':{category:'productivity', effect:{productivity:0.1}},
  },
  recipe:{'iron-gear-wheel':craft('iron-gear-wheel'), 'transport-belt':craft('transport-belt')},
  'assembling-machine':{'assembling-machine-3':assembler(4), 'assembling-machine-2':assembler(2)},
  resource:{'iron-ore':ore('iron-ore'), coal:ore('coal')},
  'mining-drill':{'electric-mining-drill':{
    mining_speed:1, resource_categories:['basic-solid'], energy_source:{type:'void'},
  }},
  fluid:{steam:{default_temperature:15, max_temperature:165.5, heat_capacity:'0.2kJ'}},
  generator:{'steam-engine':{
    fluid_box:{filter:'steam'}, maximum_temperature:165.5, fluid_usage_per_tick:0.5,
    burns_fluid:false, effectivity:1, max_power_output:'900kW',
    energy_source:{type:'electric', usage_priority:'secondary-output'},
  }},
  'burner-generator':{'burner-generator':{
    max_power_output:'10MW', burner:{type:'burner', fuel_inventory_size:1, fuel_categories:['chemical']},
    energy_source:{type:'electric', usage_priority:'secondary-output'},
  }},
  boiler:{boiler:{fluid_box:{filter:'steam'}, energy_source:{type:'void'}, energy_consumption:'1MW'}},
};
const gear = modules => ({
  type:'recipe', recipe:normal('iron-gear-wheel'), machine:normal('assembling-machine-3'),
  module_config:{modules, beacons:[]},
});
const factory = {
  id:2, name:'车间', settings:{planet:'nauvis'}, strict_source:true,
  mechanics:[
    {id:1, enabled:true, mechanic:gear(Array.from({length:4}, () => normal('speed-module-3')))},
    {id:2, enabled:true, mechanic:{type:'generator', generator:normal('steam-engine'), fluid:'steam', temperature:165}},
    {id:3, enabled:true, mechanic:{type:'mining', machine:normal('electric-mining-drill'), resource:'iron-ore'}},
  ],
  targets:[{id:4, flow:item('iron-gear-wheel'), amount:6}],
  external_inputs:[{id:5, flow:item('iron-plate'), penalty:1}],
};
const universe = {
  id:2, name:'星港', mechanics:[{id:1, enabled:true, mechanic:{
    type:'local', location:{kind:'planet', name:'nauvis'}, mechanic:gear([normal('productivity-module')]),
  }}],
};
const edit = action => ({scope:'edit', action:{project:1, target:{factory:2}, action}});
const productivity = value => ({scope:'settings', action:{project:1, target:{factory:2},
  action:{'set-value':{field:'mining_productivity', value}}}});

withBrowser({port:Number(process.env.UI_TEST_PORT || 5379)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1600, height:1000}});
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.setDefaultTimeout(10000);
  await editSession(page, [{id:1, settings:{all_accessible:true, time_scale:'seconds'},
    factories:[factory], universes:[universe]}], {prototypes, solve:true});
  await page.addInitScript(() => {
    const probe = window.probe = {completed:0};
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    ipc.invoke = async (command, args) => {
      if (command === 'sync_document') {
        // Enable the direct save shortcut behind the modal. This host has no file.
        return {...await invoke(command, args), project_paths:[[1,'fixture.metatorio']]};
      }
      if (command !== 'preview_local_edit') return invoke(command, args);
      const pause = probe.pause;
      const wait = () => new Promise(resolve => probe.release = resolve);
      probe.pause = null;
      probe.error = null;
      try {
        if (pause === 'request') await wait();
        const reply = await invoke(command, args);
        if (pause === 'reply') await wait();
        return reply;
      } catch (error) {
        probe.error = error;
        throw error;
      } finally {
        probe.completed++;
      }
    };
  });
  await page.goto(url);
  const card = id => page.locator('[data-mechanic-id="' + id + '"]');
  const modules = n => card(1).getByRole('button', {name:new RegExp('^编辑插件与插件塔：' + n + ' 个')});
  await modules(4).waitFor();
  await page.evaluate(async () => {
    window.live = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  // Both history shortcuts have real work to do if the modal leaks a key.
  await peerEdit(page, productivity(0.1), productivity(0.2), {scope:'history', action:{project:1, action:'undo'}});
  assert.ok(await page.evaluate(() => window.live.activeHistory?.undo && window.live.activeHistory.redo));
  const row = id => page.evaluate(id => window.live.selectedScope.mechanics.find(r => r.id === id).mechanic, id);
  const cursor = () => page.evaluate(() => window.live.captureEdit(1));
  const writes = () => page.evaluate(() => window.__layoutCalls.filter(c => c.command === 'dispatch').length);
  const picker = page.getByRole('dialog').filter({has:page.getByLabel('搜索原型')});
  const select = async (id, name, double = false) => {
    await card(id).locator(id === 1 && name.startsWith('assembling-machine-') ? '.machine-button' : '.icon-btn.primary').click();
    const search = picker.getByLabel('搜索原型');
    if (id === 2) {
      await picker.getByRole('button', {name:'burner-generator', exact:true}).waitFor();
      assert.equal(await picker.getByRole('button', {name:'boiler', exact:true}).count(), 0);
    }
    await search.fill(name);
    if (double) await picker.getByRole('button', {name, exact:true}).dblclick();
    else await search.press('Enter');
    await picker.waitFor({state:'hidden'});
  };
  const machine = double => select(1, 'assembling-machine-2', double);
  const removed = page.getByText(/将移除\s*2\s*个插件/);
  const apply = page.getByRole('button', {name:'应用更改', exact:true});
  const cancel = page.getByRole('button', {name:'取消', exact:true}).last();
  const hold = async (pause = 'reply', id = 1) => {
    await page.evaluate(pause => { window.probe.pause = pause; }, pause);
    if (id === 1) await machine(pause === 'request');
    else await select(id, 'burner-generator');
    await page.waitForFunction(() => !!window.probe.release);
  };
  const release = async () => {
    const completed = await page.evaluate(() => {
      const probe = window.probe;
      probe.release();
      delete probe.release;
      return probe.completed;
    });
    await page.waitForFunction(n => window.probe.completed > n, completed);
    return page.evaluate(async () => {
      await new Promise(requestAnimationFrame);
      return window.probe.error;
    });
  };

  // Four +50% modules produce three gears per second. A two-slot machine
  // produces only two. The iron order and bill of materials are unchanged.
  const delivery = async load => {
    const {status, report} = await page.evaluate(async () => {
      await window.live.recompute();
      return window.live.solve;
    });
    assert.equal(status.status, 'solved');
    const close = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-7, actual + ' != ' + expected);
    close(status.mechanics.find(r => r.mechanic === 1)?.amount, load);
    close(report.supplies.find(r => r.resource.flow.Item?.id === 'iron-plate')?.amount, 12);
    close(report.boundary.find(r => r.role === 'order' && r.resource.flow.Item?.id === 'iron-gear-wheel')?.amount, 6);
  };

  const initial = await cursor(), before = await writes();
  const original = await row(1);
  await machine();
  await page.getByText('确认更换', {exact:true}).waitFor();
  await removed.waitFor();
  await cancel.click();
  await apply.waitFor({state:'hidden'});
  assert.deepEqual(await row(1), original);
  assert.deepEqual(await cursor(), initial);

  // Enter closes search. Focus moves into the review and stays there.
  await machine();
  await removed.waitFor();
  await page.waitForFunction(button => document.activeElement === button, await cancel.elementHandle());
  for (const [key, destination] of [
    ['Tab', apply], ['Tab', cancel], ['Shift+Tab', apply], ['Shift+Tab', cancel],
  ]) {
    await page.keyboard.press(key);
    assert.ok(await destination.evaluate(button => document.activeElement === button), key);
  }
  for (const key of ['Control+z', 'Control+y', 'Control+s', 'Control+k']) {
    await page.keyboard.press(key);
    assert.ok(await cancel.evaluate(button => document.activeElement === button), key);
  }
  assert.equal(await page.getByRole('dialog', {name:'命令面板'}).count(), 0);
  await page.keyboard.press('Escape');
  await apply.waitFor({state:'hidden'});
  assert.equal(await writes(), before);
  assert.deepEqual(await cursor(), initial);
  assert.deepEqual(await row(1), original);
  await delivery(2);

  const toUniverse = async () => {
    await page.getByTitle('切换到宇宙工厂：星港').click();
    await modules(1).waitFor();
  };
  const toFactory = async () => {
    await page.getByTitle('切换到工厂：车间').click();
    await modules(4).waitFor();
  };
  // Same project, scope ID and row ID. Neither a late rejection nor a late
  // success may show the old factory's review on the universe tab.
  await hold('request');
  await toUniverse();
  await peerEdit(page, productivity(0.3));
  const late = await release();
  assert.equal(late.code, 'stale-edit');
  assert.equal(await page.getByText(late.message).count(), 0);
  assert.equal(await apply.count(), 0);
  await toFactory();

  // The same real guard failure in the active factory must reach the user,
  // without falling through to a write.
  await hold('request');
  await peerEdit(page, productivity(0.4));
  const failed = await release();
  assert.equal(failed.code, 'stale-edit');
  await page.getByText(failed.message).first().waitFor();
  assert.equal(await apply.count(), 0);
  assert.deepEqual(await row(1), original);

  await hold();
  await toUniverse();
  assert.equal(await release(), null);
  assert.equal(await apply.count(), 0);
  assert.equal(await writes(), before);

  // A retained incompatible module requires consent even at zero removals.
  const local = await row(1);
  await select(1, 'transport-belt');
  await apply.waitFor();
  await page.getByText(/以下冲突可能导致求解失败/).waitFor();
  assert.equal(await removed.count(), 0);
  assert.deepEqual(await row(1), local);
  await apply.click();
  await card(1).getByRole('button', {name:'更换配方：transport-belt', exact:true}).waitFor();
  assert.deepEqual(await row(1), {...local, recipe:normal('transport-belt')});
  assert.deepEqual(local.modules.modules, [normal('productivity-module')]);
  await toFactory();
  assert.deepEqual(await row(1), original);

  // An independent edit to #3 does not retire the pending review for #1.
  const undo = () => page.evaluate(() => window.live.undo());
  await hold();
  await peerEdit(page, edit({mechanic:{mechanic:3, action:{select:{role:'resource', value:'coal'}}}}));
  assert.equal((await row(3)).resource, 'coal');
  assert.equal(await release(), null);
  await removed.waitFor();
  await cancel.click();
  await apply.waitFor({state:'hidden'});
  await undo();
  assert.equal((await row(3)).resource, 'iron-ore');

  // Removing #1 does retire the review. Undo restores its four modules.
  await hold();
  const priorWrites = await writes();
  await peerEdit(page, edit({'mechanic-list':{remove:{mechanic:1}}}));
  await card(1).waitFor({state:'detached'});
  assert.equal(await release(), null);
  assert.equal(await apply.count(), 0);
  assert.equal(await writes(), priorWrites);
  await undo();
  await modules(4).waitFor();
  assert.deepEqual(await row(1), original);

  await machine(true);
  await removed.waitFor();
  assert.deepEqual(await row(1), original);
  await apply.click();
  await modules(2).waitFor();
  assert.deepEqual((await row(1)).machine, normal('assembling-machine-2'));
  await delivery(3);
  await undo();
  await modules(4).waitFor();
  assert.deepEqual(await row(1), original);
  await delivery(2);
  await page.evaluate(() => window.live.redo());
  await modules(2).waitFor();
  await delivery(3);

  // Changing to solid fuel clears both the working fluid and the pinned
  // temperature. The controls and the old values survive until consent.
  const workingFluid = card(2).getByRole('button', {name:/^更换流体：/});
  const temperatures = card(2).locator('.settings-button');
  await workingFluid.waitFor();
  await temperatures.click();
  await page.getByText('入口 15–165.5 ℃', {exact:true}).waitFor();
  assert.equal(await page.locator('input[placeholder="15"]').filter({visible:true}).inputValue(), '165');
  await temperatures.click();
  const steam = await row(2);
  await select(2, 'burner-generator');
  await apply.waitFor();
  await page.getByText(/将清空工作流体、输入温度/).waitFor();
  assert.deepEqual(await row(2), steam);
  await apply.click();
  await card(2).getByText('燃料 · chemical').waitFor();
  assert.equal(await workingFluid.count(), 0);
  assert.equal(await temperatures.count(), 0);
  const burner = await row(2);
  assert.deepEqual(burner.machine, normal('burner-generator'));
  assert.equal(burner.fluid, '');
  assert.equal(burner.input, null);

  // A safe change commits immediately. Re-selecting the burner is a real
  // no-op trial, so it should not write or consume an undo step.
  await select(3, 'coal');
  await page.waitForFunction(() => !window.live.busy &&
    window.live.selectedScope.mechanics.find(m => m.id === 3)?.mechanic.resource === 'coal');
  assert.equal(await apply.count(), 0);
  const after = await cursor(), committed = await writes();
  await hold('reply', 2);
  assert.equal(await release(), null);
  assert.equal(await apply.count(), 0);
  assert.equal(await writes(), committed);
  assert.deepEqual(await cursor(), after);
  await undo();
  assert.equal((await row(3)).resource, 'iron-ore');
  assert.deepEqual(await row(2), burner);
  assert.deepEqual(errors, []);
  console.log('Local edit review: guarded changes, late results, focus, machine load, repair and undo passed.');
}).catch(error => {console.error(error); process.exitCode = 1;});
