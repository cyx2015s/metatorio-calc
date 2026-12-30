const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { editSession, peerEdit } = require('./edit-session.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5221) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const old = {
    all_accessible: true,
    reactor_neighbours: { 'nuclear-reactor': 0, 'missing-mod-reactor': 255, 'retired-reactor': 7 },
    orbital_transport_costs: { rocket_export_per_kg: 1, orbital_drop_per_stack: 64, orbital_drop_spoil_penalty: 216000 },
  };
  await editSession(page, [
    { id: 1, name: '估算', settings: old, factories: [{ id: 2 }] },
    { id: 10, name: '另一个项目', settings: old, factories: [{ id: 20 }] },
    { id: 20, name: '旧项目', settings: { all_accessible: true }, factories: [{ id: 2 }] },
    { id: 30, name: '品质', settings: { major_quality: 'rare', quality_limit: 'rare', all_accessible: false },
      factories: [{ id: 2 }] },
  ]);
  await page.addInitScript(() => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const probe = window.probe = { estimates: [], quality: [], major: [], failures: [] };
    window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
      if (command === 'sync_document') {
        const reply = await invoke(command, args);
        // Only the picker sees the previous installation. The current host
        // checks its original guard when the user finally makes a choice.
        if (probe.oldGame) for (const row of reply.context_generations) if (row[0] === 1) row[1]++;
        // Current serde supplies defaults. Also exercise the old presentation
        // where a full frame omitted the estimates until the first write.
        if (reply.update.kind === 'full' && !probe.editedLegacy) {
          const settings = reply.update.document.projects.find(p => p.id === 20).settings;
          delete settings.orbital_transport_costs;
          delete settings.reactor_neighbours;
        }
        return reply;
      }
      if (command === 'accessibility') return ['normal', 'rare', 'legendary'].map(Quality => ({Quality}));
      const edit = window.__projectSetting(args.message)?.['set-value'];
      if (command === 'dispatch' && edit) {
        const log = edit.field === 'quality_limit' ? probe.quality
          : edit.field === 'major_quality' ? probe.major : probe.estimates;
        try {
          if (probe.hold === edit.field) {
            probe.hold = null;
            await new Promise(resolve => probe.release = resolve);
          }
          if (log === probe.estimates && probe.fail) throw Error('保存失败（测试）');
          const receipt = await invoke(command, args);
          if (args.message.action.project === 20) probe.editedLegacy = true;
          log.push({ ...JSON.parse(JSON.stringify(args)), changed: receipt.changed, revision: receipt.revision });
          return receipt;
        } catch (error) {
          probe.failures.push({ field: edit.field, code: error.code, expected: args.expected });
          throw error;
        }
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
  await page.evaluate(async () => {
    window.probe.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  const snapshot = id => page.evaluate(id => {
    const { runtime } = window.probe;
    const project = runtime.document.projects.find(p => p.id === id);
    return { settings: project.settings, guard: runtime.captureEdit(id), history: runtime.history };
  }, id);
  const changeProject = id => page.evaluate(id => window.probe.runtime.selectProject(id), id);
  const idle = () => page.waitForFunction(() => !window.probe.runtime.busy);
  await page.getByRole('tab', { name: /^项目/ }).click();
  const panel = page.getByRole('region', { name: '项目估算设置' });
  const number = name => panel.getByRole('spinbutton', { name, exact: true });
  const button = name => page.getByRole('button', { name, exact: true });
  const cost = number('火箭出口成本'), penalty = number('本地物品流量费率');
  const neighbours = number('邻接数量：nuclear-reactor');
  const edit = async (input, value) => { await input.fill(value); await input.press('Tab'); };
  const edits = () => page.evaluate(() => window.probe.estimates.length);
  const failures = () => page.evaluate(() => window.probe.failures);
  const save = async run => {
    const n = await edits();
    await run();
    await page.waitForFunction(n => window.probe.estimates.length > n && !window.probe.runtime.busy, n);
    assert.equal(await edits(), n + 1);
    const { changed, expected, revision } = await page.evaluate(() => window.probe.estimates.at(-1));
    assert.ok(changed);
    assert.equal(revision, expected.revision + 1);
    assert.equal((await snapshot(expected.project)).guard.revision, revision);
  };
  assert.equal(await cost.inputValue(), '1');
  assert.equal(await penalty.inputValue(), '0', 'old three-field estimates retain a zero flow penalty');
  assert.equal(await penalty.getAttribute('aria-describedby'), 'item-flow-cost-hint');
  const flowHelp = await panel.locator('#item-flow-cost-hint').innerText();
  assert.match(flowHelp, /普通工厂与宇宙工厂.*输入与输出之和（件\/秒）/);
  assert.match(flowHelp, /返还物进出各计一次.*跨地点运输、外供和目标不计入此项.*不限制单机速度/);
  assert.equal(await neighbours.inputValue(), '0');
  for (const invalid of ['', '-1', '1e309', '1e-900']) {
    await edit(cost, invalid);
    assert.equal(await edits(), 0, `invalid cost ${invalid}`);
    assert.equal(await cost.inputValue(), '1');
  }
  for (const invalid of ['-1', '1.5', '256', '', '1e-900']) {
    await edit(neighbours, invalid);
    assert.equal(await edits(), 0, `invalid neighbour ${invalid}`);
  }
  assert.deepEqual(await failures(), [], 'invalid controls never dispatch');
  const alert = panel.getByRole('alert');
  await neighbours.focus();
  const updated = { ...old.reactor_neighbours, 'nuclear-reactor': 10 };
  const focus = await peerEdit(page, { scope: 'settings', action: {
    project: 1, target: null, action: { 'set-value': { field: 'reactor_neighbours', value: updated } },
  } });
  const afterPeer = await snapshot(1);
  assert.deepEqual(afterPeer.settings.reactor_neighbours, updated);
  await edit(neighbours, '9');
  await alert.waitFor();
  await idle();
  assert.deepEqual(await failures(), [{ field: 'reactor_neighbours', code: 'stale-edit', expected: focus }]);
  assert.equal(await neighbours.inputValue(), '10', 'a stale draft cannot replace the updated table');
  assert.deepEqual(await snapshot(1), afterPeer);
  // Missing prototypes may survive unchanged or be removed individually.
  // Assigning them a new value must not commit even a partial change.
  const missing = number('邻接数量：missing-mod-reactor');
  await edit(missing, '10');
  await page.waitForFunction(() => window.probe.failures.length === 2);
  await idle();
  assert.equal(await missing.inputValue(), '255');
  assert.deepEqual(await snapshot(1), afterPeer);
  await save(() => edit(cost, '0'));
  await alert.waitFor({ state: 'hidden' });
  assert.deepEqual((await snapshot(1)).settings.orbital_transport_costs, {
    rocket_export_per_kg: 0, orbital_drop_per_stack: 64, orbital_drop_spoil_penalty: 216000, item_flow_penalty_per_sec: 0,
  });
  await save(() => edit(number('轨道投送成本'), '1e6'));
  await save(() => edit(number('变质额外成本系数'), '0.25'));
  await save(() => edit(neighbours, '255'));
  assert.deepEqual((await snapshot(1)).settings.reactor_neighbours, { ...updated, 'nuclear-reactor': 255 });
  const remove = id => save(() => button('恢复默认邻接数量：' + id).click());
  await remove('missing-mod-reactor');
  assert.equal(await missing.count(), 0);
  assert.deepEqual((await snapshot(1)).settings.reactor_neighbours, { 'nuclear-reactor': 255, 'retired-reactor': 7 });
  await page.evaluate(() => window.probe.runtime.undo());
  assert.equal(await missing.inputValue(), '255');
  assert.deepEqual((await snapshot(1)).settings.reactor_neighbours, { ...updated, 'nuclear-reactor': 255 });
  await page.evaluate(() => window.probe.runtime.redo());
  await remove('retired-reactor');
  assert.deepEqual((await snapshot(1)).settings.reactor_neighbours, { 'nuclear-reactor': 255 });
  const add = button('添加反应堆估算…');
  const fusion = () => page.getByTitle('浏览聚变反应堆目录', { exact: true }).click();
  const choose = name => page.locator('.sg-items > button[aria-label="' + name + '"]').dblclick();
  const beforePicker = await snapshot(1);
  await add.click();
  await button('取消').click();
  assert.deepEqual(await snapshot(1), beforePicker, 'cancel does not create overrides');
  const oldGame = value => page.evaluate(async value => {
    window.probe.oldGame = value;
    await window.probe.runtime.refresh();
  }, value);
  await oldGame(true);
  await add.click();
  await fusion();
  await oldGame(false);
  await choose('聚变反应堆');
  await alert.waitFor();
  await idle();
  const rejected = (await failures()).at(-1);
  assert.equal(rejected.code, 'stale-edit');
  assert.notEqual(rejected.expected.context_generation, beforePicker.guard.context_generation);
  assert.deepEqual(await snapshot(1), beforePicker);
  await remove('nuclear-reactor');
  await add.click();
  await save(() => choose('核反应堆'));
  assert.equal(await neighbours.inputValue(), '3');
  await add.click();
  await fusion();
  await save(() => choose('聚变反应堆'));
  assert.equal(await number('邻接数量：fusion-reactor').inputValue(), '3');
  assert.deepEqual((await snapshot(1)).settings.reactor_neighbours, { 'nuclear-reactor': 3, 'fusion-reactor': 3 });
  const saved = await edits();
  await add.click();
  await choose('核反应堆');
  await idle();
  assert.equal(await edits(), saved, 'selecting an existing override preserves its value');
  await save(() => edit(penalty, '0.125'));
  assert.deepEqual((await snapshot(1)).settings.orbital_transport_costs, {
    rocket_export_per_kg: 0, orbital_drop_per_stack: 1e6, orbital_drop_spoil_penalty: 0.25, item_flow_penalty_per_sec: 0.125,
  });
  await page.evaluate(() => window.probe.fail = true);
  await edit(cost, '9');
  await page.getByRole('alert').filter({ hasText: '保存失败（测试）' }).waitFor();
  assert.equal(await cost.inputValue(), '0', 'failed save restores committed value');
  await page.evaluate(() => { window.probe.fail = false; window.probe.hold = 'orbital_transport_costs'; });
  await edit(cost, '2');
  await waitFor(async () => await cost.isDisabled());
  assert.ok(await add.isDisabled());
  // Switch selection while the old project's request remains in flight.
  await changeProject(10);
  await waitFor(async () => await cost.inputValue() === '1');
  await page.evaluate(() => { window.probe.release(); delete window.probe.release; });
  await idle();
  assert.equal((await snapshot(1)).settings.orbital_transport_costs.rocket_export_per_kg, 2);
  assert.equal(await cost.inputValue(), '1', 'old reply does not overwrite the new project');
  assert.equal(await penalty.inputValue(), '0');
  assert.equal((await snapshot(1)).settings.orbital_transport_costs.item_flow_penalty_per_sec,
    0.125, 'editing a different field preserves the original project’s flow penalty');
  assert.equal(await page.getByRole('alert').filter({ hasText: '保存失败（测试）' }).count(), 0);
  await save(() => button('恢复全部默认邻接数量').click());
  assert.equal(await panel.getByRole('spinbutton', { name: /^邻接数量/ }).count(), 0);
  assert.deepEqual((await snapshot(10)).settings.reactor_neighbours, {});
  const beforeLegacyRead = await edits();
  await changeProject(20);
  await waitFor(async () => await cost.inputValue() === '262144');
  assert.equal(await number('轨道投送成本').inputValue(), '64');
  assert.equal(await number('变质额外成本系数').inputValue(), '262144');
  assert.equal(await penalty.inputValue(), '0');
  assert.equal(await edits(), beforeLegacyRead, 'reading missing fields does not write defaults');
  await save(() => edit(cost, '0'));
  assert.deepEqual((await snapshot(20)).settings.orbital_transport_costs, {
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
  await changeProject(30);
  async function pickQuality(label, switchProject = false) {
    await page.locator('#major-quality').click();
    const picker = page.getByRole('dialog', {name:'选择主品质'});
    const search = picker.getByLabel('搜索原型');
    await search.fill(label);
    if (switchProject) await changeProject(1);
    await search.press('Enter');
    await picker.waitFor({state:'detached'});
  }
  assert.equal(await limit.inputValue(), 'rare');
  assert.equal(await hint.count(), 0);
  await pickQuality('传说');
  await waitFor(async () => await limit.inputValue() === 'legendary');
  await idle();
  assert.equal(await page.evaluate(() => window.probe.major[0].expected.project), 30);
  const raised = await snapshot(30);
  assert.equal(raised.settings.major_quality, 'legendary');
  assert.equal(raised.settings.quality_limit, 'legendary');
  await limit.selectOption('normal');
  await page.waitForFunction(() => window.probe.quality.length === 1 && !window.probe.runtime.busy);
  assert.equal(await limit.inputValue(), 'legendary', 'changed=false must restore the actual quality limit');
  await page.getByText(/实际品质上限为.*更高品质/).waitFor();
  const first = await page.evaluate(() => window.probe.quality[0]);
  assert.deepEqual(first.expected, raised.guard);
  assert.equal(first.changed, false);
  assert.deepEqual(await snapshot(30), raised, 'declined lowering adds no history or publication');
  await pickQuality('稀有');
  await waitFor(async () => await page.locator('#major-quality').innerText() === '稀有');
  assert.equal(await limit.inputValue(), 'legendary', 'removing a reference does not itself lower the cap');
  await limit.selectOption('');
  await waitFor(async () => await limit.inputValue() === 'rare');
  assert.equal((await snapshot(30)).settings.quality_limit, 'rare');
  assert.deepEqual(await page.evaluate(() => window.probe.quality.at(-1).message), {
    scope: 'settings', action: {project: 30, target: null, action: {'set-value': {field: 'quality_limit', value: null}}},
  });
  await page.getByText(/实际品质上限为「稀有」/).waitFor();
  await page.evaluate(() => window.probe.hold = 'quality_limit');
  await limit.selectOption('normal');
  await page.waitForFunction(() => !!window.probe.release);
  await limit.selectOption('legendary');
  await waitFor(async () => (await snapshot(30)).settings.quality_limit === 'legendary');
  const latest = await snapshot(30);
  await page.evaluate(() => window.probe.release());
  await idle();
  const late = (await failures()).at(-1);
  assert.equal(late.field, 'quality_limit');
  assert.equal(late.code, 'stale-edit');
  assert.deepEqual(await snapshot(30), latest);
  assert.equal(await limit.inputValue(), 'legendary', 'late failures cannot restore an older choice');
  await pickQuality('普通', true);
  await page.getByText(/项目已切换，请重新选择主品质/).waitFor();
  assert.equal(await page.evaluate(() => window.probe.major.length), 2);
  assert.deepEqual(errors, []);
  console.log('Project estimates: bounds, zero, scientific notation, sibling preservation, missing prototypes, cancel, failure and project-switch isolation passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });
