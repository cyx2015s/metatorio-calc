const assert = require('node:assert/strict');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5298) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1660, height: 850 } });
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 3);
  await page.addInitScript(() => {
    const p = window.__layoutDocument.projects[0];
    p.scopes[0].name = '起点';
    p.scopes.push({ ...structuredClone(p.scopes[0]), id: {factory: 4}, name: '物流用品与电路板生产基地' });
    p.scopes.push({ ...structuredClone(p.scopes[0]), id: {factory: 3}, name: '齿轮' });
    // Same numeric id, distinct operation destinations.
    p.scopes.push({ id: {universe: 3}, name: '轨道', mechanics: [], targets: [], external_inputs: [],
      target_expressions: [], strict_source: true, strict_sink: false });
    p.settings.milestones = [{ node: { Item: 'iron-plate' }, unlocked: true }];
    const api = window.__TAURI_INTERNALS__, raw = api.invoke;
    api.invoke = async (command, args) => {
      if (command === 'milestones_ordered') return structuredClone(p.settings.milestones);
      return raw(command, args);
    };
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const menu = page.locator('.factory-menu');
  const lastMessage = () => page.evaluate(() =>
    window.__layoutCalls.filter(c => c.command === 'dispatch').at(-1)?.args.message);
  const capture = async label => {
    if (process.env.SITE_TEST_DIR) await page.locator('.appbar').screenshot({
      path: process.env.SITE_TEST_DIR + '/bar-' + label + '.png',
    });
  };
  await page.goto(url, {timeout:60_000});
  await button('科技里程碑').waitFor({timeout:60000});
  await waitFor(() => button('新建工厂').innerText().then(text => text.includes('新建工厂')));
  await capture('wide');
  for (const [name, label] of [['齿轮', '工厂'], ['轨道', '宇宙工厂']]) {
    await button(name).click({ button: 'right' });
    await menu.getByText('重命名' + label + '…').click();
    const field = page.locator('.mini-modal input');
    assert.equal(await field.inputValue(), name);
    await field.fill(name + '二');
    await field.press('Enter');
    await waitFor(async () => JSON.stringify(await lastMessage() ?? {}).includes(name + '二'));
    assert.deepEqual(await lastMessage(), {scope: 'edit', action: {
      project: 1, target: name === '轨道' ? {universe: 3} : {factory: 3}, action: {'set-name': {name: name + '二'}},
    }});
    await button(name + '二').waitFor();
    await button(name === '齿轮' ? '轨道' : '齿轮二').waitFor();
    assert.equal(await page.locator('.ftab.active').innerText(), '起点');
  }
  await button('工厂操作').click();
  assert.equal(await menu.locator('.menu-label').innerText(), '起点');
  await page.keyboard.press('Escape');
  await button('科技里程碑').click();
  const editor = page.getByRole('dialog', { name: '科技里程碑' });
  await editor.getByText(/对「布局验证」/).waitFor();
  if (process.env.SITE_TEST_DIR) await editor.screenshot({ path: process.env.SITE_TEST_DIR + '/milestones.png' });
  await editor.locator('.milestone input').uncheck();
  await waitFor(async () => (await lastMessage())?.action.action['set-milestone-unlocked']?.unlocked === false);
  assert.deepEqual(await lastMessage(), {scope: 'settings', action: {
    project: 1, target: null, action: {'set-milestone-unlocked': {node: {Item: 'iron-plate'}, unlocked: false}},
  }});
  await page.waitForFunction(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    return !runtime.busy && runtime.captureEdit(1).revision === 3 &&
      runtime.selectedProject.settings.milestones[0].unlocked === false;
  });
  assert.deepEqual(await page.evaluate(() => window.__layoutCalls
    .filter(c => c.command === 'dispatch').map(c => c.args.expected.revision)), [0, 1, 2]);
  await editor.getByText('+ 添加里程碑').click();
  await page.getByText('选择里程碑', { exact: true }).first().waitFor();
  await page.keyboard.press('Escape');
  await editor.waitFor();
  await page.keyboard.press('Escape');
  await editor.waitFor({ state: 'hidden' });
  let icons = false, overflow = false;
  for (const width of [1280, 1110, 930, 855, 750, 690, 620, 534]) {
    await page.setViewportSize({ width, height: 520 });
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
    const state = await page.locator('.appbar').evaluate(bar => ({
      fits: bar.scrollWidth <= bar.clientWidth + 1,
      icons: bar.querySelector('.quick-action')?.innerText.trim() === '',
      overflow: !!bar.querySelector('[data-guide="more"]'),
    }));
    assert.ok(state.fits, 'toolbar width ' + width);
    if (state.icons && !icons) await capture('icons');
    icons ||= state.icons;
    overflow ||= state.overflow;
  }
  assert.ok(icons && overflow);
  await capture('narrow');
  await button('工厂操作').click();
  await menu.getByText('里程碑', { exact: true }).click();
  await editor.waitFor();
  await editor.getByText('完成').click();
  await page.getByRole('combobox', {name: '切换工厂'}).click({button: 'right'});
  await menu.getByText('删除工厂…').click();
  await page.locator('.mini-modal').getByText('取消').click();
  assert.deepEqual(errors, []);
}).catch(error => { console.error(error); process.exitCode = 1; });
