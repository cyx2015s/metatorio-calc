const assert = require('node:assert/strict');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { editSession } = require('./edit-session.cjs');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5261)}, async (browser, url) => {
  const page = await browser.newPage({viewport: {width: 1280, height: 800}});
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  const item = id => ({Item: {id, quality: 'normal'}});
  const a = item('iron-plate'), b = item('iron-ore');
  // The two rows for the scripted planner result also exercise a factory
  // whose dormant rows coexist with an entirely purchased delivery.
  const disabled = ['normal','rare'].map((quality, index) => ({
    id:13 + index, enabled:false, mechanic:{type:'recipe', recipe:{id:'iron-plate', quality},
      machine:{id:'electric-furnace', quality:'normal'}, modules:{modules:[],beacons:[]}, fuel:null},
  }));
  await editSession(page, [{id:1, name:'规划', settings:{time_scale:'minutes', all_accessible:true, quality_limit:'legendary'},
    factories:[
      {id:2, name:'铸造', strict_source:true},
      {id:3, name:'另一条生产线', strict_source:true},
      // 2A + B = 6, prices 1 and 3. Buying 3 A needs no machines or net production.
      {id:4, discover_sites:true, settings:{planet:null,surface:null}, name:'表达式外供',
        external_inputs:[{id:5, flow:a, penalty:1}, {id:6, flow:b, penalty:3}],
        target_expressions:[{id:7, constant:6, terms:[
          {id:8, flow:a, coefficient:2}, {id:9, flow:b, coefficient:1},
        ]}],
      },
      {id:10, name:'保留停用行', external_inputs:[{id:11, flow:a, penalty:1}],
        targets:[{id:12, flow:a, amount:4}, {id:16, flow:a, amount:-1},
          {id:17, flow:b, amount:1}, {id:18, flow:b, amount:-1}], mechanics:disabled},
      {id:15, name:'仅限额', budgets:[{metric:'power', min:2, max:null, penalty:null}]},
    ],
  }], {solve:true});
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__;
    const invoke = api.invoke, transform = api.transformCallback, callbacks = new Map();
    let frame, f, planned = false;
    let solve;
    window.plans = [];
    // The planner and its asynchronous diagnostics are intentionally scripted.
    // All table edits and guards before and after planning are real.
    const plan = args => {
      if (args.message.action.target !== f.id) throw Error('Unexpected planning destination');
      if (window.failEmptyPlan) {
        window.failEmptyPlan = false;
        throw {code: 'auto-plan-not-solved', reason: 'infeasible', message: '测试规划矛盾',
          no_provider: [], no_consumer: [], flows: []};
      }
      window.plans.push(f.targets[0].amount);
      window.priceAtPlan = f.external_inputs.find(i => i.flow === 'Electricity')?.penalty;
      if (window.plans.length === 1) {
        throw {code: 'auto-plan-not-solved', message: '测试缺少供给',
          no_provider: [{flow:f.targets[0].flow, location:null}], no_consumer: [], flows: []};
      }
      planned = true;
      return {changed:false, revision:frame.revision, history:frame.history, created:{}, commands:[]};
    };
    api.transformCallback = fn => {
      const id = transform(fn);
      callbacks.set(id, fn);
      return id;
    };
    api.invoke = async (command, args) => {
      if (command === 'sync_document') {
        frame = await invoke(command, {base:null});
        const project = frame.update.document.projects[0];
        f = project.scopes[0];
        if (planned) f.mechanics = project.scopes.find(owner => owner.id === 10)
          .mechanics.map((m, i) => ({...m, id:i + 1, enabled:true}));
        window.__layoutDocument.projects = frame.update.document.projects;
        return frame;
      }
      if (command === 'plugin:event|listen' && args.event === 'solve-result') {
        solve = (status, report, scope = f.id, revision = frame.revision) =>
          callbacks.get(args.handler)({payload: {session: frame.session, scope,
            revision, project:1, status, report:{...report, context_generation:new Map(frame.context_generations).get(1)},
          }});
        window.publishSolve = solve;
        return 900;
      }
      if (command === 'suggest') {
        return window.__suggestions(Array.from({length: 14}, (_, i) => ({
          role: 'producer', name: i ? 'variant-' + i : 'iron-plate',
          preset: {kind:'recipe',fields:[{select:{role:'recipe',value:{id: i ? 'variant-' + i : 'iron-plate', quality: i === 12 ? 'rare' : 'normal'}}}]},
          note: i === 13 ? '仅按物品名匹配。' : undefined,
        })), args.search, {'铁板':[0]});
      }
      if (command !== 'dispatch') return invoke(command, args);
      const action = args.message.action.action;
      if (action['external-input']?.['set-penalty']) {
        await new Promise(resolve => { window.resumePrice = resolve; });
      }
      if (window.holdWrite && action.target?.['set-amount']) {
        await new Promise(resolve => { window.resumeWrite = resolve; });
      }
      const result = action.solve === 'auto-plan' ? plan(args) : await invoke(command, args);
      if (action.solve === 'auto-plan') {
        setTimeout(() => solve({status: 'solved',
          cost: 100, mechanics: [
            {mechanic: 1, amount: 1.2, cost: 4},
            {mechanic: 2, amount: 0.3, cost: 4},
          ],
          flows: [{resource:{flow:f.targets[0].flow, location:null}, amount:3},
            {resource:{flow:f.targets[1].flow, location:null}, amount:1},
            {resource:{flow:'Electricity', location:null}, amount:-1200000}],
        }, {boundary:[
          {role:'order', resource:{flow:f.targets[0].flow, location:null}, direct_target:3, amount:3},
          {role:'order', resource:{flow:f.targets[1].flow, location:null}, direct_target:1, amount:1},
        ], transfers: [{
          from: {location:null,flow:{Fluid: {name:'steam', temperature:[500,500]}}},
          to: {location:null,flow:{Fluid: {name:'steam', temperature:[165,165]}}},
          amount: 30, heat: [{location:null,flow:{FluidHeat:{filter:'steam'}}}, 2010000],
        }]}, f.id, result.revision), 20);
      } else if (action.target?.add) {
        setTimeout(() => solve({status:'not-solved', reason:'infeasible',
          description:'没有可用的配方', no_provider:[], no_consumer:[]}, undefined,
          args.message.action.target, result.revision), 10);
      }
      return result;
    };
  });
  await page.goto(url);
  // Wait for startup IPC before timing interactions. Vite compiles the page
  // lazily, and a cold dev server can still be loading the module graph.
  await page.waitForFunction(() => window.__layoutCalls?.some(c => c.command === 'take_project_open_requests'));
  page.setDefaultTimeout(7000);
  const start = page.getByRole('region', {name: '开始规划'});
  const results = page.locator('.solve-panel');
  const plan = start.getByRole('button', {name: '自动规划', exact: true});
  const amount = start.getByLabel('目标数量').first();
  const pick = page.getByRole('dialog', {name: '添加生产目标'});
  const factory = () => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0]);
  const checkNewFactories = async compact => {
    const bar = page.locator('.appbar');
    const actions = bar.locator(compact ? '.factory-menu' : '.factory-add');
    const name = '新建工厂';
    if (compact) {
      assert.equal(await bar.locator('.factory-add').count(), 0);
      await bar.getByRole('button', {name: '工厂操作', exact: true}).click();
    }
    const button = actions.getByRole('button', {name, exact: true});
    await button.waitFor();
    assert.ok((await button.boundingBox()).width >= 26);
    await button.click();
    const dialog = page.locator('.mini-modal');
    assert.equal(await dialog.locator('.mini-title').innerText(), name);
    await dialog.getByRole('button', {name: '取消'}).click();
    await dialog.waitFor({state: 'hidden'});
  };
  await results.getByText('待设置目标', {exact: true}).waitFor();
  assert.ok(await plan.isDisabled());
  await checkNewFactories(false);
  await start.getByText('+ 选择物品或流体').click();
  await pick.getByLabel('搜索原型').fill('铁板');
  assert.equal(await pick.locator('.kind-tabs').getByText('自定义', {exact: true}).count(), 0);
  await pick.getByRole('button', {name: '铁板', exact: true}).click();
  await waitFor(() => amount.evaluate(el => el === document.activeElement && el.selectionEnd === el.value.length));
  assert.equal(await amount.inputValue(), '60');
  assert.equal((await factory()).targets[0].flow.Item.quality, 'normal');
  await page.setViewportSize({width: 534, height: 400});
  const nav = page.getByRole('navigation', {name: '工作区'});
  await nav.waitFor();
  const picker = page.getByRole('combobox', {name: '切换工厂'});
  await picker.waitFor();
  await checkNewFactories(true);
  const mainAction = await plan.boundingBox();
  assert.ok(mainAction.y >= 0 && mainAction.y + mainAction.height <= 400, JSON.stringify(mainAction));
  await page.getByTitle('选择机制类型并添加到当前工厂').click();
  const menu = page.getByRole('dialog', {name: '选择要添加的机制'});
  await waitFor(async () => {
    const rect = await menu.boundingBox();
    return rect && rect.x >= 8 && rect.y >= 8 && rect.x + rect.width <= 526 && rect.y + rect.height <= 392;
  });
  await page.keyboard.press('Escape');
  await menu.waitFor({state: 'detached'});
  await nav.getByText('生产结果').click();
  await results.getByRole('button', {name: '自动规划'}).waitFor();
  await page.evaluate(() => window.publishSolve({status: 'not-solved', reason: 'infeasible',
    description: 'No feasible assignment', no_provider: [],
    no_consumer: [{Entity: {id: 'iron-ore', quality: 'normal'}}, 'Electricity', 'Heat'].map(flow => ({flow, location:null})),
  }));
  await results.getByText('待规划', {exact: true}).waitFor();
  assert.equal(await results.locator('.err-box').count(), 0);
  // A misleading translation must not turn a backend failure into a normal initial state.
  await page.evaluate(() => window.publishSolve({status:'not-solved', reason:'backend',
    description: '无可行解（目标不可达）', no_provider: [], no_consumer: [],
  }));
  await results.getByText('求解失败', {exact:true}).waitFor();
  await results.getByText('无可行解（目标不可达）').waitFor();
  // 仅缺初始供给可以先引导规划，严格消耗等真实诊断不能被起步提示覆盖。
  await page.evaluate(() => {
    const flow = window.__layoutDocument.projects[0].scopes[0].targets[0].flow;
    window.publishSolve({status: 'not-solved', reason: 'infeasible', description: '供需冲突',
      no_provider: [{flow, location:null}], no_consumer: [{flow:'Heat', location:null}]});
  });
  await results.getByText('求解失败', {exact: true}).waitFor();
  await nav.getByText('需检查').waitFor();
  assert.equal(await results.getByText('关闭严格消耗').count(), 0);
  await page.evaluate(() => window.publishSolve({status: 'not-solved', reason: 'infeasible',
    description: '没有可用的配方', no_provider: [], no_consumer: [],
  }));
  await nav.getByText('生产线').click();
  await page.setViewportSize({width: 1280, height: 800});
  await nav.waitFor({state: 'detached'});
  await results.getByText('待规划', {exact: true}).waitFor();
  assert.equal(await results.locator('.err-box').count(), 0);
  for (const [expression, expected] of [['2/s', 2], ['45*4', 3], ['120/m', 2], ['3600/h', 1]]) {
    await amount.fill(expression);
    await amount.press('Enter');
    await waitFor(async () => (await factory()).targets[0].amount === expected);
    await waitFor(async () => await page.locator('.targets-panel [aria-label="目标数量"]').inputValue() === String(expected * 60));
  }
  for (const [name, id] of [['铁矿石', 'iron-ore'], ['铁板', 'iron-plate']]) {
    if (id === 'iron-ore') {
      await page.evaluate(() => { window.failEmptyPlan = true; });
      await plan.click();
      await results.getByText('查看技术详情').waitFor();
      assert.ok(!(await results.innerText()).includes('测试规划矛盾'));
      await results.getByText('查看技术详情').click();
      assert.ok((await results.innerText()).includes('测试规划矛盾'));
      await results.getByRole('button', {name: '更换目标'}).click();
    } else {
      await start.getByRole('button', {name: '更换', exact: true}).click();
    }
    const search = page.getByRole('dialog', {name: '更改目标流'}).getByLabel('搜索原型');
    await search.fill(name);
    await search.press('Enter');
    await waitFor(async () => (await factory()).targets[0].flow.Item?.id === id);
    assert.equal((await factory()).targets[0].amount, 1);
  }
  await amount.fill('1/0');
  await amount.press('Enter');
  await start.getByText('算式无效，已恢复原值').waitFor();
  assert.equal(await amount.inputValue(), '60');
  await start.getByText('+ 添加其他目标').click();
  await pick.getByRole('button', {name: '最近使用的铁板', exact: true}).waitFor();
  await pick.locator('.quality-row').getByRole('button', {name: '稀有', exact: true}).click();
  await pick.getByLabel('搜索原型').fill('铁板');
  await pick.getByLabel('搜索原型').press('Enter');
  await waitFor(async () => (await factory()).targets.length === 2);
  assert.equal((await factory()).targets[1].flow.Item.quality, 'rare');
  await start.getByText('接入免费电力与热量').click();
  await waitFor(async () => (await factory()).external_inputs.length === 2);
  assert.deepEqual((await factory()).external_inputs.map(i => i.penalty), [0, 0]);
  assert.deepEqual((await factory()).external_inputs.map(i => i.flow), ['Electricity','Heat']);
  await start.getByText('已设 2 项').waitFor();
  await start.getByText('自定义外部输入').click();
  await page.getByLabel('搜索原型').fill('铁矿石');
  await page.getByLabel('搜索原型').press('Enter');
  await start.getByText('已设 3 项').waitFor();
  assert.equal((await factory()).external_inputs[2].flow.Item.id, 'iron-ore');

  // 从输入框直接点击规划。即使写入比点击慢，也必须使用新目标。
  await page.evaluate(() => { window.holdWrite = true; });
  await amount.fill('180/min');
  await plan.click();
  await waitFor(() => page.evaluate(() => !!window.resumeWrite));
  assert.deepEqual(await page.evaluate(() => window.plans), []);
  await page.evaluate(() => window.resumeWrite());
  await results.getByText('自动规划失败').waitFor();
  assert.deepEqual(await page.evaluate(() => window.plans), [3]);
  await results.getByTitle('添加到外部输入').waitFor();
  assert.equal(await page.getByText('测试缺少供给', {exact: true}).count(), 1);
  await page.getByRole('button', {name: '折叠右栏'}).click();
  await page.getByRole('button', {name: '查看原因与建议'}).click();
  await results.getByTitle('添加到外部输入').waitFor();
  const powerId = (await factory()).external_inputs.find(i => i.flow === 'Electricity').id;
  const power = page.locator(`[data-external-input-id="${powerId}"] input[type="number"]`);
  await power.fill('4');
  await plan.click();
  await waitFor(() => page.evaluate(() => !!window.resumePrice));
  assert.deepEqual(await page.evaluate(() => window.plans), [3], 'planning must wait for the cost edit');
  await page.evaluate(() => window.resumePrice());
  await results.getByText('生产概览').waitFor();
  assert.equal(await page.evaluate(() => window.priceAtPlan), 4e-6);
  // 两种品质的配方分别需要 1.2 和 0.3 台同型机器，不能跨工序共用一台。
  await results.locator('.metrics').getByText('3 台', {exact: true}).waitFor();
  await results.locator('.metrics').getByText('1.2 MW', {exact: true}).waitFor();
  const transfer = results.locator('.transfers');
  await transfer.getByText('资源转换 · 1 项').click();
  await transfer.getByText('释放热量 2.01 MW').waitFor();
  assert.deepEqual(await transfer.locator('[data-flow-kind]').evaluateAll(ports =>
    ports.map(p => p.dataset.flowKind)), ['Fluid', 'Fluid', 'FluidHeat']);
  assert.deepEqual(await transfer.locator('.semantic-badge').allTextContents(), ['500℃', '165℃']);
  await transfer.getByText('1800/min', {exact:true}).waitFor();
  await transfer.getByText('资源转换 · 1 项').click();
  const orders = results.locator('.target-result');
  assert.equal(await orders.count(), 2);
  await orders.filter({hasText:'普通'}).getByText('实交 180/min', {exact:true}).waitFor();
  await orders.filter({hasText:'稀有'}).getByText('实交 60/min', {exact:true}).waitFor();
  assert.equal(await start.count(), 0);

  await page.setViewportSize({width: 534, height: 400});
  await nav.getByText('目标与输入').click();
  await page.locator('.targets-panel').waitFor();
  await nav.getByText('生产结果').click();
  await results.getByText('生产概览').waitFor();
  await nav.getByText('生产线').click();
  const firstCard = page.locator('.mech-card').first();
  await firstCard.waitFor();
  const more = firstCard.getByRole('button', {name: /^更多机制操作/});
  await more.click();
  const actions = page.getByRole('menu');
  await actions.getByRole('menuitem', {name: '克隆机制'}).waitFor();
  await page.keyboard.press('ArrowUp');
  assert.equal(await page.evaluate(() => document.activeElement.innerText), '移除机制');
  await page.keyboard.press('Escape');
  await actions.waitFor({state: 'detached'});
  assert.ok(await more.evaluate(el => document.activeElement === el));
  const details = firstCard.getByRole('button', {name: '查看完整输入输出及流名称'});
  await details.click();
  await page.locator('.full-flow-list .flow-chip').first().click();
  await page.getByRole('menuitem', {name: '查看建议'}).click();
  await page.getByRole('dialog', {name: '供需建议'}).waitFor();
  await page.keyboard.press('Escape');
  await waitFor(() => details.evaluate(el => document.activeElement === el));
  await nav.getByText('生产结果').click();
  await results.getByRole('tab', {name: /^流平衡/}).click();
  const row = results.locator('.result-row').first();
  assert.ok((await row.boundingBox()).height <= 38);
  await row.getByRole('button', {name: /^更多流量操作/}).click();
  await actions.getByRole('menuitem', {name: '筛选产出机制'}).waitFor();
  const bounds = await actions.boundingBox();
  assert.ok(bounds.x >= 7 && bounds.y >= 7 && bounds.x + bounds.width <= 527 && bounds.y + bounds.height <= 393);
  await page.keyboard.press('Escape');
  await row.locator('.flow-name').click();
  const suggestions = page.getByRole('dialog', {name: '供需建议'});
  const search = suggestions.getByLabel('搜索建议');
  await search.fill('variant-12');
  await suggestions.locator('.prefs-item').filter({hasText:'variant-12'}).waitFor();
  assert.equal(await suggestions.locator('.prefs-item').count(), 1);
  await suggestions.getByText(/配方品质/).waitFor();
  await search.fill('variant-13');
  await suggestions.getByText('仅按物品名匹配。', { exact: true }).waitFor();
  await search.fill('铁板');
  await suggestions.locator('.prefs-item').filter({hasText:'铁板'}).waitFor();
  assert.equal(await suggestions.locator('.prefs-item').count(), 1);
  await search.press('Escape');
  await suggestions.waitFor({state: 'detached'});
  assert.ok(await row.locator('.result-value').evaluate(el => document.activeElement === el));

  await page.evaluate(() => window.publishSolve({status: 'not-solved', reason: 'infeasible',
    description: '复算缺少输入', no_provider: [{flow:'Electricity',location:null}], no_consumer: [],
  }, {plan: {candidates_used: 2}}));
  await results.getByText(/已写入 2 条机制/).waitFor();
  await results.getByText('复算缺少输入').waitFor();
  await results.getByTitle('添加到外部输入').click();
  await page.getByText(/已保留原价 4（每 MW）/).waitFor();
  await waitFor(() => power.evaluate(el => document.activeElement === el));
  assert.equal((await factory()).external_inputs.length, 3);
  assert.equal(await power.inputValue(), '4');
  await picker.selectOption({label: '另一条生产线'});
  await start.getByText('+ 选择物品或流体').waitFor();
  assert.equal(await picker.locator('option:checked').innerText(), '另一条生产线');
  await picker.selectOption({label: '表达式外供'});
  // Opening these tabs runs the real solver. An expression can select an
  // entirely purchased product, including a zero delivery of the alternative.
  await nav.getByText('生产结果').click();
  const supplies = results.locator('.transactions');
  await supplies.getByText('实际外供 · 1 项').waitFor();
  await supplies.getByText('铁板', {exact: true}).waitFor();
  await supplies.getByText('180/min', {exact: true}).waitFor();
  await supplies.getByText('费用 3', {exact: true}).waitFor();
  assert.equal(await results.locator('.transaction').count(), 1);
  assert.equal(await results.locator('.result-row').count(), 0);
  const delivery = (name, amount) => orders.filter({has: page.getByText(name, {exact:true})})
    .filter({has: page.getByText(`实交 ${amount}/min`, {exact:true})});
  assert.equal(await orders.count(), 2);
  await delivery('铁板', 180).getByText('表达式目标').waitFor();
  await delivery('铁矿石', 0).getByText('表达式目标').waitFor();
  assert.doesNotMatch(await results.innerText(), /完全配平|实际处置/);
  await picker.selectOption({label: '保留停用行'});
  await nav.getByText('生产结果').click();
  await supplies.getByText('180/min', {exact: true}).waitFor();
  await delivery('铁板', 180).getByText('直接目标 180/min').waitFor();
  await delivery('铁矿石', 0).getByText('直接目标 0/min').waitFor();
  assert.equal(await orders.count(), 2, '合并相同资源，完整保留相抵为零的订单');
  assert.equal(await results.locator('.result-row').count(), 0);
  await nav.getByText('生产线').click();
  await firstCard.getByText('已停用 · 单位流量').waitFor();
  await details.click();
  await page.locator('.full-flow-list').getByText('已停用，以下为单位机制流量').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('.mech-group-toggle').click();
  await page.locator('.mech-group-toggle').getByText('全部已停用').waitFor();
  await picker.selectOption({label: '另一条生产线'});
  await supplies.waitFor({state: 'detached'});
  await picker.selectOption({label: '仅限额'});
  await start.getByText('按预算规划', {exact: true}).waitFor();
  await start.getByText('1 项工厂预算').waitFor();
  assert.ok(await plan.isEnabled());
  await picker.selectOption({label: '另一条生产线'});
  await start.getByText('+ 选择物品或流体').waitFor();
  assert.ok(await plan.isDisabled());
  assert.deepEqual(errors, []);
  console.log('Planning start passed: target focus, rates, quality, supply, delayed writes, diagnostics, result overview and narrow navigation.');
}).catch(error => { console.error(error); process.exitCode = 1; });
