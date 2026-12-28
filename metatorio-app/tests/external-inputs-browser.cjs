const { withBrowser } = require('./browser-harness.cjs');
const {seed, waitFor} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5204) }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1100}});
    const errors = [];
    page.on('pageerror', error => errors.push(String(error)));
    await seed(page, 16);
    await page.addInitScript(() => {
      const factory = window.__layoutDocument.projects[0].factories[0];
      factory.external_inputs.push({id: 300, flow: 'Electricity', penalty: 123});
      const resources = [{Entity: {id: 'coal', quality: 'normal'}}, {Fluid: {name: 'water', temperature: [15, 15]}}];
      const raw = window.__TAURI_INTERNALS__.invoke;
      let nextId = 301;
      window.__TAURI_INTERNALS__.invoke = async (command, args) => {
        if (command === 'implicit_sources') return resources.filter(flow => !factory.external_inputs.some(input => JSON.stringify(input.flow) === JSON.stringify(flow)));
        const value = await raw(command, args);
        if (command === 'dispatch') {
          const action = args.message.action?.action?.table?.['external-input'];
          // Match Tauri's JSON boundary: do not retain Svelte proxy objects in
          // the mock document, which sync_document later structured-clones.
          const find = flow => factory.external_inputs.find(input => JSON.stringify(input.flow) === JSON.stringify(flow));
          if (action?.add) {
            const old = find(action.add.flow);
            if (old) return {...value, changed: false, created: {external_inputs: []},
              existing_external_input: {id: old.id, penalty: old.penalty}};
            factory.external_inputs.push({...JSON.parse(JSON.stringify(action.add)), id: nextId++});
          }
          for (const price of action?.['set-prices']?.prices ?? []) {
            const old = find(price.flow);
            if (old) old.penalty = price.penalty;
            else factory.external_inputs.push({...JSON.parse(JSON.stringify(price)), id: nextId++});
          }
          if (action?.['set-flow']) {
            const {input, flow} = action['set-flow'];
            const old = find(flow);
            if (old && old.id !== input) throw Error('目标资源已有外部输入，不能覆盖价格');
            factory.external_inputs.find(i => i.id === input).flow = JSON.parse(JSON.stringify(flow));
          }
          if (action?.['set-penalty']) factory.external_inputs.find(input => input.id === action['set-penalty'].input).penalty = action['set-penalty'].penalty;
          if (action?.remove) factory.external_inputs.splice(factory.external_inputs.findIndex(input => input.id === action.remove.input), 1);
        }
        return value;
      };
    });
    await page.goto(url);
    const panel = page.getByRole('region', {name: '外部输入', exact: true});
    const freeEnergy = panel.getByRole('button', {name: /免费电力与热量$/});
    const inputs = () => page.evaluate(() => window.__layoutDocument.projects[0].factories[0].external_inputs);
    const writes = () => page.evaluate(() => window.__layoutCalls.filter(c => c.command === 'dispatch')
      .map(c => c.args.message.action?.action?.table?.['external-input']).filter(Boolean));
    const power = panel.locator('[data-external-input-id="300"]').getByRole('spinbutton');
    await panel.getByRole('button', {name: '+ 添加外部输入', exact:true}).click();
    const modal = page.getByRole('dialog', {name: '添加外部输入流'});
    await modal.locator('.kind-tabs').getByRole('button', {name: '电', exact: true}).click();
    await modal.getByRole('button', {name: '添加', exact: true}).click();
    await page.getByText(/外部输入 #300 已存在，已保留原价 123000000（每 MW）/).waitFor();
    await waitFor(() => power.evaluate(node => document.activeElement === node));
    assert.deepEqual(await inputs(), [{id: 300, flow: 'Electricity', penalty: 123}]);
    assert.deepEqual(await writes(), [{add:{flow:'Electricity', penalty:1}}]);
    for (const value of ['', '1e-500', '1e-320', '-1']) {
      await power.fill(value);
      await power.press('Tab');
      await waitFor(async () => await power.inputValue() === '123000000');
    }
    assert.equal((await writes()).length, 1, 'invalid costs never reach dispatch');
    await power.fill('1e-9');
    await power.press('Tab');
    await waitFor(async () => (await inputs())[0].penalty === 1e-9 / 1e6);
    assert.equal(Number(await power.inputValue()), 1e-9);
    await freeEnergy.click();
    await waitFor(async () => await freeEnergy.isDisabled());
    await panel.getByRole('button', { name: '已接入免费电力与热量', exact: true }).waitFor();
    assert.deepEqual((await inputs()).map(({id, flow, penalty}) => ({id, flow, penalty})), [
      {id: 300, flow: 'Electricity', penalty: 0}, {id: 301, flow: 'Heat', penalty: 0},
    ]);
    assert.deepEqual((await writes()).slice(2), [{'set-prices': {prices: [
      {flow: 'Electricity', penalty: 0}, {flow: 'Heat', penalty: 0},
    ]}}], 'free energy has one undo boundary');
    const manualRows = panel.locator('.rows').first().locator('.row-item');
    await manualRows.filter({has: page.locator('[data-flow-kind="Heat"]')}).getByRole('button', {name: '移除外部输入', exact: true}).click();
    await waitFor(async () => !(await freeEnergy.isDisabled()));
    await freeEnergy.click();
    await waitFor(async () => (await inputs()).length === 2 && await freeEnergy.isDisabled());
    assert.equal((await inputs()).filter(input => input.flow === 'Electricity').length, 1);

    await panel.getByRole('button', {name: /^禁用环境资源：.*煤炭/}).click();
    await waitFor(async () => (await inputs()).some(input => input.flow?.Entity?.id === 'coal' && input.penalty === 1e12));
    await waitFor(async () => await panel.getByRole('button', {name: /^撤销禁用：.*煤炭/}).count() === 1).catch(async error => {
      throw Error(`${error}\n${JSON.stringify({errors, inputs: await inputs(), text: await panel.textContent(), buttons: await panel.locator('button').evaluateAll(nodes => nodes.map(node => [node.textContent, node.getAttribute('aria-label')])), calls: await page.evaluate(() => window.__layoutCalls.slice(-5))})}`);
    });
    assert.equal(await panel.getByRole('button', {name: /^禁用环境资源：.*煤炭/}).count(), 0);
    assert.ok((await manualRows.filter({hasText: '煤炭'}).textContent()).includes('已禁用'));
    await panel.getByRole('button', {name: /^撤销禁用：.*煤炭/}).click();
    await panel.getByRole('button', {name: /^禁用环境资源：.*煤炭/}).waitFor();
    assert.equal((await inputs()).some(input => input.flow?.Entity?.id === 'coal'), false);

    // Display time scale is minutes: disabling still sends the same internal cost.
    await panel.getByRole('button', {name: /^禁用环境资源：.*水/}).click();
    await waitFor(async () => (await inputs()).some(input => input.flow?.Fluid?.name === 'water' && input.penalty === 1e12));
    const coalRow = panel.locator('.row-item.implicit').filter({hasText: '煤炭'});
    await coalRow.getByRole('button', {name: '设为手动外部输入', exact: true}).click();
    await waitFor(async () => (await inputs()).some(input => input.flow?.Entity?.id === 'coal' && input.penalty === 0));
    assert.equal(await panel.getByRole('button', {name: /^撤销禁用：.*煤炭/}).count(), 0);
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      window.__layoutDocument.projects[0].factories[0].external_inputs.push({
        id: 598, flow: {Fluid: {name: 'water', temperature: [14.5, 15]}}, penalty: 2,
      });
      await runtime.refresh();
    });
    const low = panel.locator('[data-external-input-id="598"]').getByLabel('期望温度下限（℃）');
    await low.fill('14.9999');
    await low.press('Tab');
    await waitFor(async () => (await inputs()).find(row => row.id === 598).flow.Fluid.temperature[0] === 14.9999);
    const before = await inputs();
    await low.fill('15');
    await low.press('Tab');
    await page.getByText(/目标资源已有外部输入，不能覆盖价格/).first().waitFor();
    assert.equal(await low.inputValue(), '14.9999', 'a rejected identity change restores the visible range');
    assert.deepEqual(await inputs(), before);
    const calls = await page.evaluate(() => window.__layoutCalls.filter(call => call.command === 'dispatch'));
    assert.ok(calls.every(call => call.args.message.scope === 'factory' && call.args.message.action.project === 1 && call.args.message.action.factory === 2 && call.args.message.action.action.table['external-input']));
    for (const {args} of calls) {
      if (!args.message.action.action.table['external-input'].remove) {
        assert.equal(args.expected?.session, 'browser');
        assert.equal(args.expected?.project, 1);
      }
    }
    await page.setViewportSize({width: 800, height: 700});
    assert.equal(await page.evaluate(() => document.body.scrollWidth > innerWidth), false);
    assert.deepEqual(errors, []);
    console.log('External input shortcuts passed: zero-cost energy, reuse, suppression, restore, unit independence, implicit promotion and existing scoped messages only.');
}).catch(error => { console.error(error); process.exitCode = 1; });
