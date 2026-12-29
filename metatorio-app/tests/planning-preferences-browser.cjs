// Verify UI intent and rollback at the IPC boundary. Rust validates actual slots.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5366) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1500, height: 910 } });
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    window.__catalogSource = () => ({installation:6});
    const doc = window.__layoutDocument, plans = doc.projects[0].planning.enumerate_beacons;
    const tower = (quality, count) => ({
      beacon: { id: 'beacon', quality }, count, share: 1.5,
      modules: [[{ id: 'speed-module-3', quality: 'rare' }, count]],
    });
    plans.push(
      { strategy: 'custom', module_config: { modules: [], beacons: [tower('rare', 1), tower('normal', 2)] } },
      { strategy: 'custom', module_config: { modules: [], beacons: [] } },
    );
    doc.projects.push({ ...structuredClone(doc.projects[0]), id: 50, name: '乙', factories: [] });
    let revision = 1;
    const history = { can_undo: false, can_redo: false };
    window.probe = { plans, writes: [], stale: 0, advance() { revision++; } };
    api.invoke = async (command, args) => {
      if (command === 'sync_document') return {
        ...window.__catalogFrame(), revision, history, context_generations: [[1, 6]],
        dirty_projects: [], project_paths: [], offline_generations: [],
        solve_generations: window.__scopeVersions(doc),
        update: { kind: 'full', document: structuredClone(doc) },
      };
      const setting = window.__projectSetting(args?.message);
      const direct = setting?.['set-value'];
      const action = setting?.planning ?? (direct?.field === 'ignore_surface_conditions' ? direct : null);
      if (command !== 'dispatch' || !action) return invoke(command, args);
      const guard = args.expected;
      if (guard?.project !== 1 || guard.revision !== revision || guard.context_generation !== 6) {
        window.probe.stale++;
        throw Error('规划偏好已更新');
      }
      if (window.probe.reject) {
        window.probe.rejected = structuredClone(action);
        const message = window.probe.reject;
        window.probe.reject = null;
        throw Error(message);
      }
      window.probe.writes.push(action);
      const edit = action['enumerated-beacon-module'];
      const config = edit?.action['replace-config']?.config;
      if (config) plans[edit.beacon].module_config = structuredClone(config);
      const strategy = action['set-enumerated-beacon-strategy'];
      if (strategy) plans[strategy.beacon].strategy = strategy.strategy;
      return { revision: ++revision, history, changed: true, created: {}, commands: [] };
    };
  });
  await page.goto(url);
  await page.getByRole('button', { name: '规划偏好', exact: true }).click();
  const prefs = page.locator('.prefs-modal');
  const rows = prefs.locator('.prefs-item.column');
  const quantities = rows.first().locator('.chip-num');
  const first = quantities.first();
  const commands = () => page.evaluate(() => window.probe.writes);
  const towers = () => page.evaluate(() => window.probe.plans[0].module_config.beacons);
  const original = await towers();
  const idle = () => page.waitForFunction(() => !window.probe.runtime.busy);
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.probe.runtime = runtime;
  });
  const change = async (input, text) => {
    await input.fill(text);
    await input.blur();
    await idle();
  };
  const chooseTower = async () => {
    const picker = page.getByRole('dialog', { name: '选择枚举插件塔' });
    await picker.locator('.q-chip[aria-label="传说"]').click();
    await picker.getByRole('button', { name: '插件塔', exact: true }).click();
    await picker.waitFor({ state: 'detached' });
    await idle();
  };
  const swap = rows.first().getByRole('button', { name: '选择插件塔' }).first();
  assert.equal(await quantities.count(), 2, 'both kinds in a custom plan are visible');
  await swap.click();
  await chooseTower();
  const changed = await towers();
  assert.deepEqual(changed, [{ ...original[0], beacon: { id: 'beacon', quality: 'legendary' } }, original[1]]);
  assert.equal((await commands()).length, 1, 'replace in one operation, no hidden third tower');
  // Quality bonuses are assessed by the receiver, not the base prototype's 2 slots.
  await change(first, '3');
  assert.equal((await towers())[0].modules[0][1], 3);
  for (const invalid of ['', '1e-900', '-1', '1.2']) {
    await change(first, invalid);
    assert.equal(await first.inputValue(), '3');
  }
  assert.equal((await commands()).length, 2, 'invalid text must never zero the configuration');
  await page.evaluate(() => { window.probe.reject = '插件总数超过槽位'; });
  await change(first, '4');
  await page.locator('.toast-notice').filter({ hasText: '超过槽位' }).waitFor();
  assert.equal(await first.inputValue(), '3');
  await change(first, '0');
  assert.equal((await towers())[0].modules[0][1], 0, 'an empty module slot is valid');
  await rows.last().getByRole('button', { name: '选择插件塔' }).click();
  await chooseTower();
  const add = (await commands()).at(-1)['enumerated-beacon-module'];
  assert.equal(add.beacon, 1);
  assert.equal(add.action['add-beacon'].beacon.quality, 'legendary');

  // Guard a draft when it acquires focus, before another edit is published.
  await first.focus();
  await page.evaluate(async () => {
    const { plans, runtime, advance } = window.probe;
    plans[0].module_config.beacons[0].beacon.quality = 'rare';
    advance();
    await runtime.refresh();
  });
  await change(first, '1');
  assert.equal(await first.inputValue(), '0');
  assert.equal(await page.evaluate(() => window.probe.stale), 1);
  const strategy = rows.first().locator('select');
  await page.evaluate(() => { window.probe.reject = '自动布局只支持一行单塔配置'; });
  await strategy.selectOption('single-column-dense');
  await idle();
  assert.equal(await strategy.inputValue(), 'custom');
  assert.equal(await quantities.count(), 2);
  const ignore = prefs.getByLabel('忽略表面条件', { exact: true });
  await page.evaluate(() => { window.probe.reject = '数据源不可用'; });
  await ignore.click();
  await idle();
  assert.equal(await ignore.isChecked(), false);
  assert.deepEqual(await page.evaluate(() => window.probe.rejected), {field: 'ignore_surface_conditions', value: true});

  // An edit behind the picker changes what the same numeric row addresses.
  await swap.click();
  await page.evaluate(async () => {
    const { plans, runtime, advance } = window.probe;
    plans[0].module_config.beacons.reverse();
    advance();
    await runtime.refresh();
  });
  await chooseTower();
  assert.equal(await page.evaluate(() => window.probe.stale), 2);
  assert.equal((await towers())[0].beacon.quality, 'normal');
  assert.equal((await commands()).length, 4);
  // Keyboard users can leave focus on one select across completed edits.
  const layout = rows.last().locator('select');
  await layout.focus();
  for (const mode of ['single-column-dense', 'sparse-beacons-dense-machines']) {
    await layout.selectOption(mode);
    await idle();
    assert.equal(await layout.inputValue(), mode);
    assert.equal(await layout.evaluate(input => input === document.activeElement), true);
  }
  await swap.click();
  await page.evaluate(() => window.probe.runtime.selectProject(50));
  await chooseTower();
  await prefs.waitFor({ state: 'hidden' });
  assert.equal((await commands()).length, 6);
  assert.equal(await page.evaluate(() => window.probe.stale), 2, 'no callback redirected to another project');
  assert.deepEqual(errors, []);
  console.log('Planning preferences passed: versioned drafts, quality, multi-tower edits and rollback.');
}).catch(error => { console.error(error); process.exitCode = 1; });
