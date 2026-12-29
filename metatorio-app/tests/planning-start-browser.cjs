const assert = require('node:assert/strict');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5261)}, async (browser, url) => {
  const page = await browser.newPage({viewport: {width: 1280, height: 800}});
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 2);
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__;
    const invoke = api.invoke, transform = api.transformCallback, callbacks = new Map();
    const f = window.__layoutDocument.projects[0].factories[0];
    const machines = f.mechanics;
    f.mechanics = [];
    f.targets = [];
    f.strict_sink = false;
    window.__layoutDocument.projects[0].factories.push({...structuredClone(f), id: 3, name: '另一条生产线'});
    // 2A + B = 6, prices 1 and 3. Buying 3 A needs no machines or net production.
    const item = id => ({Item: {id, quality: 'normal'}});
    const a = item('iron-plate'), b = item('iron-ore');
    window.__layoutDocument.projects[0].factories.push({
      ...structuredClone(f), id: 4, name: '表达式外供',
      external_inputs: [{id: 5, flow: a, penalty: 1}, {id: 6, flow: b, penalty: 3}],
      target_expressions: [{id: 7, constant: 6, terms: [
        {id: 8, flow: a, coefficient: 2}, {id: 9, flow: b, coefficient: 1},
      ]}],
    }, {
      ...structuredClone(f), id: 10, name: '保留停用行',
      external_inputs: [{id: 11, flow: a, penalty: 1}],
      targets: [{id: 12, flow: a, amount: 3}],
      mechanics: structuredClone(machines).map((m, i) => ({...m, id: 13 + i, enabled: false})),
    }, {
      ...structuredClone(f), id: 15, name: '仅限额',
      budgets: [{metric: 'power', min: 2, max: null, penalty: null}],
    });
    let solve, nextId = 20;
    window.plans = [];
    api.transformCallback = fn => {
      const id = transform(fn);
      callbacks.set(id, fn);
      return id;
    };
    api.invoke = async (command, args) => {
      if (command === 'plugin:event|listen' && args.event === 'solve-result') {
        solve = (status, report, factory = 2) => callbacks.get(args.handler)({payload: {session: 'browser', scope:'factory', result:{revision: 0, project: 1, factory, status, report}}});
        window.publishSolve = solve;
        return 900;
      }
      if (command === 'suggest') {
        return Array.from({length: 14}, (_, i) => ({
          role: 'producer', name: i ? 'variant-' + i : 'iron-plate',
          preset: {kind:'recipe',fields:[{select:{role:'recipe',value:{id: i ? 'variant-' + i : 'iron-plate', quality: i === 12 ? 'rare' : 'normal'}}}]},
          note: i === 13 ? '仅按物品名匹配。' : undefined,
        }));
      }
      const result = await invoke(command, args);
      if (command !== 'dispatch') return result;
      const action = args.message.action?.action?.table;
      const goal = action?.target?.add;
      const input = action?.['external-input']?.add;
      const edit = action?.target?.['set-amount'];
      const change = action?.target?.['set-flow'];
      if (change) f.targets.find(t => t.id === change.target).flow = change.flow;
      if (goal) f.targets.push({...JSON.parse(JSON.stringify(goal)), id: nextId++});
      if (input) {
        const old = f.external_inputs.find(i => JSON.stringify(i.flow) === JSON.stringify(input.flow));
        if (old) return {...result, changed: false, created: {external_inputs: []},
          existing_external_input: {id: old.id, penalty: old.penalty}};
        f.external_inputs.push({...JSON.parse(JSON.stringify(input)), id: nextId++});
      }
      const priceEdit = action?.['external-input']?.['set-penalty'];
      if (priceEdit) {
        await new Promise(resolve => { window.resumePrice = resolve; });
        f.external_inputs.find(i => i.id === priceEdit.input).penalty = priceEdit.penalty;
      }
      for (const price of action?.['external-input']?.['set-prices']?.prices ?? []) {
        const old = f.external_inputs.find(i => i.flow === price.flow);
        if (old) old.penalty = price.penalty;
        else f.external_inputs.push({...price, id: nextId++});
      }
      if (edit) {
        if (window.holdWrite) await new Promise(resolve => { window.resumeWrite = resolve; });
        f.targets.find(t => t.id === edit.target).amount = edit.amount;
      }
      if (args.message.scope === 'edit' && args.message.action.action.solve === 'auto-plan') {
        if (window.failEmptyPlan) {
          window.failEmptyPlan = false;
          throw {code: 'auto-plan-not-solved', reason: 'infeasible', message: '测试规划矛盾',
            no_provider: [], no_consumer: [], flows: []};
        }
        window.plans.push(f.targets[0].amount);
        window.priceAtPlan = f.external_inputs.find(i => i.flow === 'Electricity')?.penalty;
        if (window.plans.length === 1) {
          throw {code: 'auto-plan-not-solved', message: '测试缺少供给',
            no_provider: [f.targets[0].flow], no_consumer: [], flows: []};
        }
        f.mechanics = machines;
        setTimeout(() => solve({status: 'solved',
          cost: 100, mechanics: [
            {mechanic: 1, amount: 1.2, cost: 4, rate: 1.2, scale: 1},
            {mechanic: 2, amount: 0.3, cost: 4, rate: 0.3, scale: 1},
          ],
          flows: [{flow: f.targets[0].flow, amount: 3}, {flow: 'Electricity', amount: -1200000}],
        }, {transfers: [{
          from: {Fluid: {name:'steam', temperature:[500,500]}},
          to: {Fluid: {name:'steam', temperature:[165,165]}},
          amount: 30, released_heat_watts: 2010000,
        }]}), 20);
      } else if (goal || action?.solve === 'recompute') {
        setTimeout(() => solve(goal
          ? {status: 'not-solved', reason: 'infeasible', description: '没有可用的配方', no_provider: [], no_consumer: []}
          : {status: 'solved', cost: 0, mechanics: [], flows: []}), 10);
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
  const factory = () => page.evaluate(() => window.__layoutDocument.projects[0].factories[0]);
  const checkNewFactories = async compact => {
    const bar = page.locator('.appbar');
    const actions = bar.locator(compact ? '.factory-menu' : '.factory-add');
    for (const name of ['新建工厂', '新建宇宙工厂']) {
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
    }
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
    no_consumer: [{Entity: {id: 'iron-ore', quality: 'normal'}}, 'Electricity', 'Heat'],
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
    const flow = window.__layoutDocument.projects[0].factories[0].targets[0].flow;
    window.publishSolve({status: 'not-solved', reason: 'infeasible', description: '供需冲突', no_provider: [flow], no_consumer: ['Heat']});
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
  assert.deepEqual(await page.evaluate(() => window.__layoutCalls.filter(c => c.command === 'dispatch')
    .map(c => c.args.message.action?.action?.table?.['external-input']).filter(Boolean)), [
    {'set-prices': {prices: [{flow: 'Electricity', penalty: 0}, {flow: 'Heat', penalty: 0}]}},
  ]);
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
  assert.equal(await transfer.locator('.flow-ref').count(), 2);
  await transfer.getByText('资源转换 · 1 项').click();
  assert.equal(await results.getByText('净产出 180/min').count(), 1, '普通品质的净产出不能重复归给稀有品质');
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
  assert.equal(await suggestions.locator('.prefs-item').count(), 1);
  await suggestions.getByText(/配方品质/).waitFor();
  await search.fill('variant-13');
  await suggestions.getByText('仅按物品名匹配。', { exact: true }).waitFor();
  await search.fill('铁板');
  assert.equal(await suggestions.locator('.prefs-item').count(), 1);
  await search.press('Escape');
  await suggestions.waitFor({state: 'detached'});
  assert.ok(await row.locator('.result-value').evaluate(el => document.activeElement === el));

  await page.evaluate(() => window.publishSolve({status: 'not-solved', reason: 'infeasible',
    description: '复算缺少输入', no_provider: ['Electricity'], no_consumer: [],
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
  assert.equal(await picker.inputValue(), 'factory:3');
  await picker.selectOption({label: '表达式外供'});
  const publishPurchase = id => page.evaluate(id => {
    const f = window.__layoutDocument.projects[0].factories.find(f => f.id === id);
    window.publishSolve({status: 'solved', cost: 3, mechanics: [], flows: []}, {
      supplies: [{resource: {flow: f.external_inputs[0].flow, location: null}, amount: 3, cost: 3}],
    }, f.id);
  }, id);
  await publishPurchase(4);
  await nav.getByText('生产结果').click();
  const supplies = results.locator('.transactions');
  await supplies.getByText('实际外供 · 1 项').waitFor();
  await supplies.getByText('铁板', {exact: true}).waitFor();
  await supplies.getByText('180/min', {exact: true}).waitFor();
  await supplies.getByText('费用 3', {exact: true}).waitFor();
  assert.equal(await results.locator('.transaction').count(), 1);
  assert.equal(await results.locator('.result-row, .target-result').count(), 0);
  assert.doesNotMatch(await results.innerText(), /完全配平|实际处置/);
  await picker.selectOption({label: '保留停用行'});
  await publishPurchase(10);
  await nav.getByText('生产结果').click();
  await supplies.getByText('180/min', {exact: true}).waitFor();
  await results.locator('.target-result').getByText('目标 180/min').waitFor();
  assert.equal(await results.locator('.target-result').getByText(/净产出/).count(), 0);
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
