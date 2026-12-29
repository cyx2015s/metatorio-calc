// Select through the real editor, including fast confirmation. The fixture
// returns the consequences of a Rust trial, never edits the row on preview.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5379) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  page.setDefaultTimeout(10000);
  await seed(page, 3);
  await page.addInitScript(() => {
    const p = window.__layoutDocument.projects[0], factory = p.factories[0];
    factory.name = '车间';
    const normal = id => ({ id, quality: 'normal' });
    const ordinary = factory.mechanics[0].mechanic;
    ordinary.recipe = normal('iron-gear-wheel');
    ordinary.machine = normal('assembling-machine-3');
    ordinary.modules = { modules: Array.from({length: 4}, () => normal('speed-module-3')), beacons: [] };
    const local = structuredClone(ordinary);
    local.modules.modules = [normal('productivity-module')];
    const generator = {
      type:'generator', machine:normal('steam-engine'), fluid:'steam', input:165,
    };
    factory.mechanics[1].mechanic = generator;
    const mining = factory.mechanics[2].mechanic;
    mining.machine = normal('electric-mining-drill');
    mining.modules = {modules:[], beacons:[]};
    p.universes = [{ id: 2, name: '星港', targets: [], external_inputs: [], target_expressions: [],
      strict_source: true, strict_sink: false, mechanics: [{ id: 1, enabled: true,
        location: {kind: 'planet', name: 'nauvis'}, mechanic: local,
      }] }];
    const g = window.probe = { revision: 3, trials: [], writes: [], machines: [], ordinary, local, generator, mining };
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    ipc.invoke = async (command, args = {}) => {
      if (command === 'sync_document') {
        const reply = await invoke(command, args);
        return { ...reply, revision: g.revision, context_generations: [[1, 19]],
          // Ensure history and direct save are actionable behind the confirmation.
          history: {can_undo:true, can_redo:true}, project_paths:[[1,'fixture.metatorio']],
          solve_generations: window.__scopeVersions(reply.update.document, g.revision) };
      }
      if (command === 'catalog_index') {
        const result = await invoke(command, args);
        for (const [kind, name, localized_name] of [
          ['machine','assembling-machine-3','组装机 3 型'], ['recipe','iron-gear-wheel','铁齿轮'],
          ['recipe','transport-belt','传送带'], ['generator','steam-engine','蒸汽机'],
          ['generator','burner-generator','燃烧发电机'], ['mining-machine','electric-mining-drill','电力采矿机'],
        ]) if (!result.entries.some(e => e.kind === kind && e.name === name)) {
          result.entries.push({ ...result.entries.find(e => e.kind === kind), name, localized_name });
        }
        return result;
      }
      if (command === 'mechanic_options' && args.field?.prototype === 'machine') {
        g.machines.push(structuredClone(args));
        if (args.mechanic === 1) return {kind:'prototype',role:'machine', names:['assembling-machine-3','assembling-machine-2']};
        if (args.mechanic === 2) return {kind:'prototype',role:'machine', names:['steam-engine','burner-generator']};
        return invoke(command, args);
      }
      if (command === 'editor_facts' && args.kind.device?.kind === 'generator') {
        const burner = args.name === 'burner-generator';
        return {...await invoke(command, args),
          controls: {fluid: !burner, input: !burner, converted_fuel:burner, output: false, heat: null, fuel: null,
            working: args.kind.device.fluid === 'steam' && !burner
              ? {grades:[15,165.5], default_input:15, separate:null} : null},
          burner_fuel_categories: burner ? ['chemical'] : [],
          burns_fluid: burner ? null : false, machine_energy_source: burner ? 'burner' : null};
      }
      if (command === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{ project: 1, universe: 2, revision: g.revision,
        report:{context_generation:19}, status: { status: 'solved', cost: 0, flows: [], mechanics: [] } }};
      const edit = args.message?.action?.action?.mechanic;
      if (!edit || !['preview_local_edit', 'dispatch'].includes(command)) return invoke(command, args);
      const located = args.message.action.target.universe === 2;
      const preview = command === 'preview_local_edit';
      (preview ? g.trials : g.writes).push(JSON.parse(JSON.stringify(args)));
      if (args.expected?.revision !== g.revision || g.stale)
        throw { code: 'stale-edit', message: '预览版本已过期', no_provider:[], no_consumer:[], flows:[] };
      if (preview) {
        if (g.pause) {
          const fail = g.pause === 'reject';
          g.pause = false;
          await new Promise(resolve => { window.releaseTrial = resolve; });
          if (fail) throw {code:'preview-failed', message:'车间旧预览错误'};
        }
        const clean = {changed:true,machine:null, removed_modules:0, cleared_fields:[], issues:[]};
        if (located) return {...clean, issues:['传送带配方不支持保留的产能插件']};
        if (edit.mechanic === 2 && generator.machine.id === 'burner-generator' && generator.fluid === '')
          return {...clean, changed:false};
        if (edit.mechanic === 2) return {...clean, machine:normal('burner-generator'),
          cleared_fields:['工作流体','输入温度']};
        if (edit.mechanic === 3) return clean;
        return {...clean, machine:normal('assembling-machine-2'), removed_modules:2};
      }
      if (located) local.recipe = edit.action.select.value;
      else if (edit.mechanic === 2) Object.assign(generator, {
        machine:edit.action.select.value, fluid:'', input:null,
      });
      else if (edit.mechanic === 3) mining.resource = edit.action.select.value;
      else {
        ordinary.machine = edit.action.select.value;
        ordinary.modules.modules.length = 2;
      }
      return { revision: ++g.revision, changed: true, commands: [], created: {}, history: {can_undo:true, can_redo:false} };
    };
  });
  const card = id => page.locator('[data-mechanic-id="' + id + '"]');
  const modules = n => card(1).getByRole('button', {name:new RegExp('^编辑插件与插件塔：' + n + ' 个')});
  const openFixture = async () => {
    await page.goto(url);
    await modules(4).waitFor();
    await page.evaluate(async () => {
      window.live = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
    });
  };
  await openFixture();
  const published = revision => page.waitForFunction(revision =>
    window.live.captureEdit(1).revision === revision && !window.live.busy, revision);
  const picker = page.getByRole('dialog').filter({has:page.getByLabel('搜索原型')});
  const select = async (id, name, field = '.icon-btn.primary', label) => {
    await card(id).locator(field).click();
    const search = picker.getByLabel('搜索原型');
    if (id === 2) {
      await picker.getByRole('button', {name:'燃烧发电机', exact:true}).waitFor();
      assert.equal(await picker.getByRole('button', {name:'锅炉', exact:true}).count(), 0,
        'generator catalog entries outside the compatible set must not leak into the picker');
    }
    await search.fill(name);
    if (label) await picker.getByRole('button', {name:label, exact:true}).dblclick();
    else await search.press('Enter');
  };
  const machine = label => select(1, 'assembling-machine-2', '.machine-button', label);
  const removed = page.getByText(/将移除\s*2\s*个插件/);
  const apply = page.getByRole('button', {name:'应用更改', exact:true});
  const read = () => page.evaluate(() => window.probe);
  const expected = (revision, target, mechanic, action) => ({
    message: {scope:'edit', action:{project:1, target, action:{mechanic:{mechanic, action}}}},
    expected: {session:'browser', project:1, revision, context_generation:19},
  });
  const swap = expected(3, {factory:2}, 1, {select:{role:'machine',value:{id:'assembling-machine-2', quality:'normal'}}});
  await machine();
  await page.getByText('确认更换', {exact:true}).waitFor();
  await removed.waitFor();
  assert.deepEqual((await read()).trials, [swap]);
  await page.getByRole('button', {name:'取消', exact:true}).last().click();
  await apply.waitFor({state:'hidden'});
  assert.deepEqual((await read()).writes, []);
  assert.equal((await read()).ordinary.modules.modules.length, 4);

  // The search box disappeared after Enter. No click or focus() should
  // be needed to keep keyboard navigation inside the newly opened review.
  await machine();
  await removed.waitFor();
  const cancel = page.getByRole('button', {name:'取消', exact:true}).last();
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
  assert.deepEqual(await page.evaluate(() => window.__layoutCalls
    .filter(({command}) => command === 'dispatch')
    .map(({args}) => args.message)
    .filter(m => m.scope === 'history' || m.action?.['save-project'])), []);
  await page.keyboard.press('Escape');
  await apply.waitFor({state:'hidden'});
  assert.deepEqual((await read()).writes, []);
  assert.equal((await read()).ordinary.modules.modules.length, 4);

  // A failed trial must not fall through to the old direct write path.
  await page.evaluate(() => { window.probe.stale = true; });
  await machine('组装机 2 型');
  await page.getByText(/预览版本已过期/).first().waitFor();
  assert.deepEqual((await read()).writes, []);
  assert.equal(await apply.count(), 0);
  if (await picker.isVisible()) await page.keyboard.press('Escape');
  await page.evaluate(() => { window.probe.stale = false; });

  const hold = async (pause = true) => {
    await page.evaluate(pause => {
      delete window.releaseTrial;
      window.probe.pause = pause;
    }, pause);
    await machine();
    await page.waitForFunction(() => !!window.releaseTrial);
  };
  const release = () => page.evaluate(async () => {
    window.releaseTrial();
    await new Promise(requestAnimationFrame);
  });
  // Same project, scope number, row number and revision. A delayed trial
  // from the factory must never prompt the user on the universe tab.
  await hold();
  await page.getByTitle('切换到宇宙工厂：星港').click();
  await modules(1).waitFor();
  await release();
  assert.equal(await apply.count(), 0);
  assert.deepEqual((await read()).writes, []);

  // A retained incompatible module is a reason to confirm even at zero removals.
  await select(1, 'transport-belt');
  await page.getByText(/传送带配方不支持保留的产能插件/).first().waitFor();
  const recipe = expected(3, {universe:2}, 1, {select:{role:'recipe',value:{id:'transport-belt', quality:'normal'}}});
  assert.deepEqual((await read()).trials, [swap, swap, swap, swap, recipe]);
  assert.deepEqual((await read()).writes, []);
  assert.equal(await removed.count(), 0);
  await apply.click();
  await published(4);
  const { writes, ordinary, local } = await read();
  assert.deepEqual(writes, [recipe]);
  assert.equal(ordinary.recipe.id, 'iron-gear-wheel');
  assert.equal(local.recipe.id, 'transport-belt');
  assert.equal(local.modules.modules[0].id, 'productivity-module');

  await page.getByTitle('切换到工厂：车间').click();
  await modules(4).waitFor();
  await machine('组装机 2 型');
  await removed.waitFor();
  assert.equal((await read()).writes.length, 1);
  await apply.click();
  await modules(2).waitFor();
  const machineEdit = {...swap, expected:{...swap.expected, revision:4}};

  // No slot loss or unresolved issues. Clearing either field still requires consent.
  const workingFluid = card(2).getByRole('button', {name:/^更换流体：/});
  const temperatures = card(2).locator('.settings-button');
  assert.equal(await workingFluid.count(), 1);
  assert.equal(await temperatures.count(), 1);
  await temperatures.click();
  await page.getByText('入口 15–165.5 ℃', {exact:true}).waitFor();
  assert.equal(await page.locator('input[placeholder="15"]').filter({visible: true}).inputValue(),'165');
  await temperatures.click();
  await select(2, 'burner-generator');
  assert.deepEqual((await read()).machines.at(-1), {mechanic:2,field:{prototype:'machine'},request:{
    session:'browser',project:1,scope:{factory:2},revision:5,context_generation:19,
  }});
  await apply.waitFor();
  await page.getByText(/工作流体/).first().waitFor();
  await page.getByText(/输入温度/).first().waitFor();
  assert.equal((await read()).generator.input, 165);
  assert.deepEqual((await read()).writes, [recipe, machineEdit]);
  await apply.click();
  await published(6);
  const generatorEdit = expected(5, {factory:2}, 2, {select:{role:'machine',value:{id:'burner-generator',quality:'normal'}}});

  // A safe change keeps the one-step UX, with no quality on a resource.
  await select(3, 'coal');
  await published(7);
  const miningEdit = expected(6, {factory:2}, 3, {select:{role:'resource',value:'coal'}});
  const done = await read();
  assert.equal(await apply.count(), 0);
  assert.deepEqual(done.trials.slice(5), [machineEdit, generatorEdit, miningEdit]);
  assert.deepEqual(done.writes, [recipe, machineEdit, generatorEdit, miningEdit]);
  await page.getByText('燃料 · chemical').waitFor();
  assert.equal(await workingFluid.count(), 0);
  assert.equal(await temperatures.count(), 0);
  assert.equal(done.generator.fluid, '');
  assert.equal(done.generator.input, null);
  assert.equal(done.mining.resource, 'coal');

  // A no-op is decided by the same reducer as a repair, after the trial.
  await select(2, 'burner-generator');
  await page.waitForFunction(n => window.probe.trials.length > n, done.trials.length);
  await picker.waitFor({state:'hidden'});
  assert.equal(await apply.count(), 0);
  assert.deepEqual((await read()).writes, done.writes);

  // Start with the four installed modules again. A rejected trial for a
  // superseded owner must not post a notification over the new workspace.
  await openFixture();
  await hold('reject');
  await page.getByTitle('切换到宇宙工厂：星港').click();
  await modules(1).waitFor();
  await release();
  assert.equal(await page.getByText(/车间旧预览错误/).count(), 0);
  await page.getByTitle('切换到工厂：车间').click();
  await modules(4).waitFor();

  // An independent edit to #3 does not invalidate the pending review for #1.
  await hold();
  await page.evaluate(async () => {
    window.probe.mining.resource = 'coal';
    window.probe.revision++;
    await window.live.refresh();
  });
  await published(4);
  await release();
  await removed.waitFor();
  await cancel.click();
  await apply.waitFor({state:'hidden'});

  // Removing #1 does invalidate it, even though the tab, context and
  // selection have not changed. Do not offer to edit a vanished row.
  await hold();
  await page.evaluate(async () => {
    window.__layoutDocument.projects[0].factories[0].mechanics.shift();
    window.probe.revision++;
    await window.live.refresh();
  });
  await published(5);
  await card(1).waitFor({state:'detached'});
  await release();
  assert.equal(await apply.count(), 0);
  assert.deepEqual((await read()).trials, [swap, swap, machineEdit]);
  assert.deepEqual((await read()).writes, []);
  assert.deepEqual(errors, []);
}).catch(error => { console.error(error); process.exitCode = 1; });
