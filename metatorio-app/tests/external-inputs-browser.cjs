const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {editSession} = require('./edit-session.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5204) }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1100}});
    const errors = [];
    page.on('pageerror', error => errors.push(String(error)));
    const water = low => ({Fluid: {name:'water', temperature:[low, 15]}});
    const initial = [
      {id:300, flow:'Electricity', penalty:123},
      {id:298, flow:water(15), penalty:7},
      {id:299, flow:water(14.5), penalty:2},
    ];
    await editSession(page, [{id:1, name:'外供', settings:{time_scale:'minutes'}, factories:[
      {id:2, name:'能源与温度', settings:{planet:'nauvis'}, external_inputs:initial},
    ]}]);
    await page.goto(url);
    const panel = page.getByRole('region', {name: '外部输入', exact: true});
    const freeEnergy = panel.getByRole('button', {name: /免费电力与热量$/});
    const snapshot = () => page.evaluate(() => {
      const r = window.editor;
      return {
        inputs:r.document.projects[0].factories[0].external_inputs,
        revision:r.captureEdit(1).revision, diagnostic:r.lastDiagnostic?.code ?? null,
        busy:r.busy, canUndo:r.activeHistory?.undo != null, canRedo:r.activeHistory?.redo != null,
      };
    });
    const inputs = async () => (await snapshot()).inputs;
    const idle = () => waitFor(async () => !(await snapshot()).busy);
    const energies = rows => rows.filter(row => ['Electricity','Heat'].includes(row.flow));
    const power = panel.locator('[data-external-input-id="300"]').getByRole('spinbutton');
    await power.waitFor();
    await page.evaluate(async () => {
      window.editor = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
    });
    await panel.getByRole('button', {name: '+ 添加外部输入', exact:true}).click();
    const modal = page.getByRole('dialog', {name: '添加外部输入流'});
    await modal.locator('.kind-tabs').getByRole('button', {name: '电', exact: true}).click();
    await modal.getByRole('button', {name: '添加', exact: true}).click();
    await waitFor(() => power.evaluate(node => document.activeElement === node));
    await idle();
    const start = await snapshot();
    assert.deepEqual(start.inputs, initial);
    assert.equal(start.canUndo, false);
    assert.equal(start.diagnostic, null);
    for (const value of ['', '1e-500', '1e-320', '-1']) {
      await power.fill(value);
      await power.press('Tab');
      await waitFor(async () => await power.inputValue() === '123000000');
    }
    assert.deepEqual(await snapshot(), start, 'invalid editor values do not change prices or history');
    await power.fill('1e-9');
    await power.press('Tab');
    await waitFor(async () => (await inputs())[0].penalty === 1e-9 / 1e6);
    assert.equal(Number(await power.inputValue()), 1e-9);
    await idle();
    const paid = await snapshot();
    assert.equal(paid.revision, start.revision + 1);
    await freeEnergy.click();
    await waitFor(async () => await freeEnergy.isDisabled());
    await idle();
    const free = await snapshot();
    assert.deepEqual(energies(free.inputs).map(({flow, penalty}) => [flow, penalty]), [
      ['Electricity', 0], ['Heat', 0],
    ]);
    assert.equal(free.inputs.find(row => row.flow === 'Electricity').id, 300);
    assert.equal(free.revision, paid.revision + 1);
    await page.evaluate(() => window.editor.undo());
    const restored = await snapshot();
    assert.deepEqual(restored.inputs, paid.inputs, 'one undo restores the price and removes the new supply');
    assert.equal(restored.canRedo, true);
    assert.equal(Number(await power.inputValue()), 1e-9);
    await page.evaluate(() => window.editor.redo());
    assert.deepEqual(await inputs(), free.inputs);
    assert.equal(await freeEnergy.isDisabled(), true);
    const manualRows = panel.locator('.rows').first().locator('.row-item');
    await manualRows.filter({has: page.locator('[data-flow-kind="Heat"]')}).getByRole('button', {name: '移除外部输入', exact: true}).click();
    await waitFor(async () => !(await freeEnergy.isDisabled()));
    await freeEnergy.click();
    await waitFor(async () => energies(await inputs()).length === 2 && await freeEnergy.isDisabled());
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
    await panel.getByRole('button', {name: /^禁用环境资源：.*铁矿石/}).click();
    await waitFor(async () => (await inputs()).some(input => input.flow?.Entity?.id === 'iron-ore' && input.penalty === 1e12));
    const coalRow = panel.locator('.row-item.implicit').filter({hasText: '煤炭'});
    await coalRow.getByRole('button', {name: '设为手动外部输入', exact: true}).click();
    await waitFor(async () => (await inputs()).some(input => input.flow?.Entity?.id === 'coal' && input.penalty === 0));
    assert.equal(await panel.getByRole('button', {name: /^撤销禁用：.*煤炭/}).count(), 0);
    const low = panel.locator('[data-external-input-id="299"]').getByLabel('期望温度下限（℃）');
    await low.fill('14.9999');
    await low.press('Tab');
    await waitFor(async () => (await inputs()).find(row => row.id === 299).flow.Fluid.temperature[0] === 14.9999);
    await idle();
    const before = await snapshot();
    await low.fill('15');
    await low.press('Tab');
    await waitFor(async () => (await snapshot()).diagnostic === 'duplicate-external-price');
    await idle();
    assert.equal(await low.inputValue(), '14.9999', 'a rejected identity change restores the visible range');
    assert.deepEqual(await snapshot(), {...before, diagnostic:'duplicate-external-price'});
    await page.evaluate(() => window.editor.undo());
    assert.deepEqual((await inputs()).filter(row => row.flow.Fluid), initial.slice(1),
      'the rejected edit left no undo step');
    await page.setViewportSize({width: 800, height: 700});
    assert.equal(await page.evaluate(() => document.body.scrollWidth > innerWidth), false);
    assert.deepEqual(errors, []);
    console.log('Desktop edit session passed energy pricing, undo/redo, implicit sources and temperature conflict recovery.');
}).catch(error => { console.error(error); process.exitCode = 1; });
