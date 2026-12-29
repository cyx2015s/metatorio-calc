const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5221) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 5);
  await page.addInitScript(() => {
    const doc = window.__layoutDocument;
    Object.assign(doc.projects[0].settings, {
      reactor_neighbours: { 'nuclear-reactor': 0, 'missing-mod-reactor': 255 },
      orbital_transport_costs: { rocket_export_per_kg: 1, orbital_drop_per_stack: 64, orbital_drop_spoil_penalty: 216000 },
    });
    const other = structuredClone(doc.projects[0]);
    other.id = 10; other.name = '另一个项目'; other.factories[0].id = 20;
    doc.projects.push(other);
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__estimateEdits = [];
    window.__qualityEdits = [];
    window.__majorEdits = [];
    let revision = 1, generation = 2;
    window.__advanceEstimates = () => {
      doc.projects[0].settings.reactor_neighbours['missing-mod-reactor'] = 10;
      revision++;
    };
    window.__reloadGame = () => { generation++; };
    window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
      if (command === 'sync_document') return {
        ...await invoke(command, args), session: 'browser', revision, context_generations: [[1, generation], [10, generation]],
      };
      const edit = window.__projectSetting(args.message)?.['set-value'];
      if (command === 'accessibility') return ['normal', 'rare', 'legendary'].map(Quality => ({Quality}));
      if (command === 'dispatch' && edit?.field === 'major_quality') {
        window.__majorEdits.push(structuredClone(args));
        const settings = doc.projects.find(p => p.id === args.message.action.project).settings;
        settings.major_quality = edit.value;
        if (settings.major_quality === 'legendary') settings.quality_limit = 'legendary';
        return {revision: ++revision, changed:true, created:{}, commands:[], history:{can_undo:true,can_redo:false}};
      }
      if (command === 'dispatch' && edit?.field === 'quality_limit') {
        window.__qualityEdits.push(structuredClone(args));
        const settings = doc.projects.find(p => p.id === args.message.action.project).settings;
        const previous = settings.quality_limit;
        const requested = edit.value;
        if (window.__holdQuality) {
          window.__holdQuality = false;
          await new Promise(resolve => window.__releaseQuality = resolve);
          throw '品质编辑已过期（测试）';
        }
        settings.quality_limit = requested === 'legendary' ? requested : settings.major_quality;
        const changed = previous !== settings.quality_limit;
        if (changed) revision++;
        return {revision, changed, created:{}, commands:[], history:{can_undo:true,can_redo:false}};
      }
      if (command === 'dispatch' && (edit?.field === 'reactor_neighbours' || edit?.field === 'orbital_transport_costs')) {
        const guard = args.expected;
        if (guard && (guard.project !== args.message.action.project ||
          guard.revision !== revision || guard.context_generation !== generation)) throw '编辑已过期（测试）';
        window.__estimateEdits.push(structuredClone(args.message));
        if (window.__estimateFail) throw '保存失败（测试）';
        if (window.__estimateDelay) await new Promise(resolve => window.__estimateRelease = resolve);
        const project = doc.projects.find(p => p.id === args.message.action.project);
        project.settings[edit.field] = edit.value;
        return { revision: ++revision, changed: true, created: {}, commands: [], history: { can_undo: true, can_redo: false } };
      }
      if (command === 'catalog_index') {
        const index = await invoke(command, args);
        if (!index.entries.some(entry => entry.kind === 'fusion-reactor')) {
          index.entries.push({ ...index.entries.find(entry => entry.kind === 'reactor'), kind: 'fusion-reactor', name: 'fusion-reactor', localized_name: '聚变反应堆' });
        }
        return index;
      }
      return invoke(command, args);
    };
  });
  await page.goto(url);
  await page.getByRole('tab', { name: /^项目/ }).click();
  const panel = page.getByRole('region', { name: '项目估算设置' });
  const cost = page.getByRole('spinbutton', { name: '火箭出口成本', exact: true });
  const penalty = panel.getByRole('spinbutton', { name: '本地物品流量费率', exact: true });
  const edit = async (input, value) => { await input.fill(value); await input.press('Tab'); };
  const edits = () => page.evaluate(() => window.__estimateEdits.length);
  assert.equal(await cost.inputValue(), '1');
  assert.equal(await penalty.inputValue(), '0', 'old three-field estimates retain a zero flow penalty');
  assert.equal(await penalty.getAttribute('aria-describedby'), 'item-flow-cost-hint');
  const flowHelp = await panel.locator('#item-flow-cost-hint').innerText();
  assert.match(flowHelp, /普通工厂与宇宙工厂.*输入与输出之和（件\/秒）/);
  assert.match(flowHelp, /返还物进出各计一次.*跨地点运输、外供和目标不计入此项.*不限制单机速度/);
  assert.equal(await page.getByRole('spinbutton', { name: '邻接数量：nuclear-reactor', exact: true }).inputValue(), '0');
  for (const invalid of ['', '-1', '1e309', '1e-900']) {
    await edit(cost, invalid);
    assert.equal(await edits(), 0, `invalid cost ${invalid}`);
    assert.equal(await cost.inputValue(), '1');
  }
  for (const invalid of ['-1', '1.5', '256', '', '1e-900']) {
    await edit(page.getByRole('spinbutton', { name: '邻接数量：nuclear-reactor', exact: true }), invalid);
    assert.equal(await edits(), 0, `invalid neighbour ${invalid}`);
  }
  const neighbours = page.getByRole('spinbutton', { name: '邻接数量：nuclear-reactor', exact: true });
  const stale = panel.getByRole('alert').filter({ hasText: '编辑已过期' });
  await neighbours.focus();
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.__advanceEstimates();
    await runtime.refresh();
  });
  await edit(neighbours, '10');
  await stale.waitFor();
  assert.equal(await neighbours.inputValue(), '0', 'a stale draft cannot replace the updated table');
  assert.equal(await page.getByRole('spinbutton', { name: '邻接数量：missing-mod-reactor' }).inputValue(), '10');
  await edit(cost, '0');
  await stale.waitFor({ state: 'hidden' });
  await waitFor(async () => await edits() === 1 && await cost.isEnabled());
  assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[0].settings.orbital_transport_costs), {
    rocket_export_per_kg: 0, orbital_drop_per_stack: 64, orbital_drop_spoil_penalty: 216000, item_flow_penalty_per_sec: 0,
  });
  await edit(page.getByRole('spinbutton', { name: '轨道投送成本', exact: true }), '1e6');
  await waitFor(async () => await edits() === 2 && await cost.isEnabled());
  await edit(page.getByRole('spinbutton', { name: '变质额外成本系数', exact: true }), '0.25');
  await waitFor(async () => await edits() === 3 && await cost.isEnabled());
  await edit(page.getByRole('spinbutton', { name: '邻接数量：nuclear-reactor', exact: true }), '255');
  await waitFor(async () => await edits() === 4 && await cost.isEnabled());
  await page.getByRole('button', { name: '恢复默认邻接数量：missing-mod-reactor', exact: true }).click();
  await waitFor(async () => await edits() === 5 && await cost.isEnabled());
  assert.equal(await page.getByRole('spinbutton', { name: '邻接数量：missing-mod-reactor', exact: true }).count(), 0);
  await page.getByRole('button', { name: '添加反应堆估算…' }).click();
  await page.getByRole('button', { name: '取消', exact: true }).click();
  assert.equal(await edits(), 5, 'cancel does not create overrides');
  await page.getByRole('button', { name: '添加反应堆估算…' }).click();
  await page.getByTitle('浏览聚变反应堆目录', { exact: true }).click();
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.__reloadGame();
    await runtime.refresh();
  });
  await page.locator('.sg-items > button[aria-label="聚变反应堆"]').dblclick();
  await stale.waitFor();
  assert.equal(await edits(), 5, 'a picker retains the game generation it opened under');
  await page.getByRole('button', { name: '恢复默认邻接数量：nuclear-reactor', exact: true }).click();
  await waitFor(async () => await edits() === 6 && await cost.isEnabled());
  await page.getByRole('button', { name: '添加反应堆估算…' }).click();
  await page.locator('.sg-items > button[aria-label="核反应堆"]').dblclick();
  await waitFor(async () => await edits() === 7 && await cost.isEnabled());
  assert.equal(await page.getByRole('spinbutton', { name: '邻接数量：nuclear-reactor', exact: true }).inputValue(), '3');
  await page.getByRole('button', { name: '添加反应堆估算…' }).click();
  await page.getByTitle('浏览聚变反应堆目录', { exact: true }).click();
  await page.locator('.sg-items > button[aria-label="聚变反应堆"]').dblclick();
  await waitFor(async () => await edits() === 8 && await cost.isEnabled());
  assert.equal(await page.getByRole('spinbutton', { name: '邻接数量：fusion-reactor', exact: true }).inputValue(), '3');
  await page.getByRole('button', { name: '添加反应堆估算…' }).click();
  await page.locator('.sg-items > button[aria-label="核反应堆"]').dblclick();
  assert.equal(await edits(), 8, 'selecting an existing override preserves its value');
  await edit(penalty, '0.125');
  await waitFor(async () => await edits() === 9 && await cost.isEnabled());
  assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[0].settings.orbital_transport_costs), {
    rocket_export_per_kg: 0, orbital_drop_per_stack: 1e6, orbital_drop_spoil_penalty: 0.25, item_flow_penalty_per_sec: 0.125,
  });
  await page.evaluate(() => window.__estimateFail = true);
  await edit(cost, '9');
  await page.getByRole('alert').filter({ hasText: '保存失败（测试）' }).waitFor();
  assert.equal(await cost.inputValue(), '0', 'failed save restores committed value');
  await page.evaluate(() => { window.__estimateFail = false; window.__estimateDelay = true; });
  await edit(cost, '2');
  await waitFor(async () => await cost.isDisabled());
  assert.equal(await panel.getByRole('button', { name: '添加反应堆估算…' }).isDisabled(), true);
  // Switch selection while the old project's request remains in flight.
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.selectProject(10);
  });
  await waitFor(async () => await cost.inputValue() === '1');
  await page.evaluate(() => window.__estimateRelease());
  await waitFor(async () => await page.evaluate(() => window.__layoutDocument.projects[0].settings.orbital_transport_costs.rocket_export_per_kg === 2));
  assert.equal(await cost.inputValue(), '1', 'old reply does not overwrite the new project');
  assert.equal(await penalty.inputValue(), '0');
  assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].settings.orbital_transport_costs.item_flow_penalty_per_sec),
    0.125, 'editing a different field preserves the original project’s flow penalty');
  assert.equal(await page.getByRole('alert').filter({ hasText: '保存失败（测试）' }).count(), 0);
  await page.evaluate(() => window.__estimateDelay = false);
  await page.getByRole('button', { name: '恢复全部默认邻接数量', exact: true }).click();
  await waitFor(async () => await panel.getByRole('spinbutton', { name: /^邻接数量/ }).count() === 0);
  assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[1].settings.reactor_neighbours), {});
  const beforeLegacyRead = await edits();
  await page.evaluate(async () => {
    delete window.__layoutDocument.projects[1].settings.orbital_transport_costs;
    delete window.__layoutDocument.projects[1].settings.reactor_neighbours;
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.refresh();
  });
  await waitFor(async () => await cost.inputValue() === '262144');
  assert.equal(await page.getByRole('spinbutton', { name: '轨道投送成本', exact: true }).inputValue(), '64');
  assert.equal(await page.getByRole('spinbutton', { name: '变质额外成本系数', exact: true }).inputValue(), '262144');
  assert.equal(await penalty.inputValue(), '0');
  assert.equal(await edits(), beforeLegacyRead, 'reading missing fields does not write defaults');
  await edit(cost, '0');
  await waitFor(async () => await edits() === beforeLegacyRead + 1 && await cost.isEnabled());
  assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[1].settings.orbital_transport_costs), {
    rocket_export_per_kg: 0, orbital_drop_per_stack: 64, orbital_drop_spoil_penalty: 262144, item_flow_penalty_per_sec: 0,
  });
  await panel.scrollIntoViewIfNeeded();
  if (process.env.ESTIMATES_SCREENSHOT) await page.screenshot({ path: process.env.ESTIMATES_SCREENSHOT });
  assert.equal(await panel.evaluate(el => el.scrollWidth > el.clientWidth), false);
  const limit = page.locator('#quality-limit');
  assert.equal(await limit.locator('option[value=""]').innerText(), '普通（默认）');
  await page.setViewportSize({width: 534, height: 480});
  await page.getByRole('navigation', {name:'工作区'}).getByText('目标与输入').click();
  await page.getByRole('tab', {name:/^项目/}).click();
  const hint = page.locator('#quality-limit-hint');
  await hint.scrollIntoViewIfNeeded();
  assert.match(await hint.innerText(), /关闭「无视可达性」后，上限才会生效/);
  assert.ok(await hint.evaluate(el => el.parentElement.scrollWidth <= el.parentElement.clientWidth + 1));
  await page.setViewportSize({width:1600, height:1000});
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const project = window.__layoutDocument.projects[1];
    project.factories[0].mechanics = [];
    Object.assign(project.settings, {major_quality:'rare', quality_limit:'rare', all_accessible:false});
    await runtime.refresh();
  });
  async function pickQuality(label, changeProject = false) {
    await page.locator('#major-quality').click();
    const picker = page.getByRole('dialog', {name:'选择主品质'});
    const search = picker.getByLabel('搜索原型');
    await search.fill(label);
    if (changeProject) await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.selectProject(1);
    });
    await search.press('Enter');
    await picker.waitFor({state:'detached'});
  }
  assert.equal(await limit.inputValue(), 'rare');
  assert.equal(await hint.count(), 0);
  await pickQuality('传说');
  await waitFor(async () => await limit.inputValue() === 'legendary');
  assert.equal(await page.evaluate(() => window.__majorEdits[0].expected.project), 10);
  await limit.selectOption('normal');
  await waitFor(() => page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    return window.__qualityEdits.length === 1 && !runtime.busy;
  }));
  assert.equal(await limit.inputValue(), 'legendary', 'changed=false must restore the actual quality limit');
  await page.getByText(/实际品质上限为.*更高品质/).waitFor();
  const first = await page.evaluate(() => window.__qualityEdits[0]);
  assert.equal(first.expected.project, 10);
  assert.equal(first.expected.session, 'browser');
  await pickQuality('稀有');
  await waitFor(async () => await page.locator('#major-quality').innerText() === '稀有');
  assert.equal(await limit.inputValue(), 'legendary', 'removing a reference does not itself lower the cap');
  await limit.selectOption('');
  await waitFor(async () => await limit.inputValue() === 'rare');
  assert.deepEqual(await page.evaluate(() => window.__qualityEdits.at(-1).message), {
    scope: 'settings', action: {project: 10, target: null, action: {'set-value': {field: 'quality_limit', value: null}}},
  });
  await page.getByText(/实际品质上限为「稀有」/).waitFor();
  await page.evaluate(() => window.__holdQuality = true);
  await limit.selectOption('normal');
  await waitFor(() => page.evaluate(() => !!window.__releaseQuality));
  await limit.selectOption('legendary');
  await waitFor(() => page.evaluate(() => window.__layoutDocument.projects[1].settings.quality_limit === 'legendary'));
  await page.evaluate(() => window.__releaseQuality());
  await page.getByText(/品质编辑已过期（测试）/).first().waitFor();
  assert.equal(await limit.inputValue(), 'legendary', 'late failures cannot restore an older choice');
  await pickQuality('普通', true);
  await page.getByText(/项目已切换，请重新选择主品质/).waitFor();
  assert.equal(await page.evaluate(() => window.__majorEdits.length), 2);
  assert.deepEqual(errors, []);
  console.log('Project estimates: bounds, zero, scientific notation, sibling preservation, missing prototypes, cancel, failure and project-switch isolation passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });
