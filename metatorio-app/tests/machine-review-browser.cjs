// Review, batch disable, history and publication all use one Rust host.
// The browser controls delivery order, the file destination and game changes.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { editSession, peerEdit } = require('./edit-session.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5391) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1500, height: 840 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const normal = id => ({ id, quality: 'normal' });
  const recipe = id => ({ type: 'recipe', recipe: normal(id), machine: normal('assembling-machine-2') });
  const local = (id, name, product) => ({ id, enabled: true, mechanic: {
    type: 'local', location: { kind: 'planet', name }, mechanic: recipe(product),
  } });
  // The same assembler can make gears, but cannot smelt plates or build a rocket.
  await editSession(page, [{ id: 1, name: '设备', settings: { all_accessible: true },
    factories: [
      { id: 2, name: '铸造', mechanics: [
        { id: 2210, enabled: true, mechanic: recipe('rocket-part') },
        { id: 1357, enabled: true, mechanic: recipe('iron-gear-wheel') },
        { id: 1842, enabled: true, mechanic: recipe('iron-plate') },
        { id: 1850, enabled: true, mechanic: recipe('steel-plate') },
        { id: 1882, enabled: false, mechanic: recipe('iron-plate') },
      ] },
      { id: 3, name: '精炼' },
    ],
    universes: [
      { id: 9, name: '星港', mechanics: [
        local(30, 'nauvis', 'iron-plate'), local(31, 'fulgora', 'steel-plate'),
        local(32, 'nauvis', 'iron-gear-wheel'),
      ] },
      { id: 10, name: '分页', mechanics: Array.from({ length: 52 }, (_, i) => local(i + 100, 'nauvis', 'iron-plate')) },
    ],
  }]);
  await page.addInitScript(() => {
    const probe = window.probe = {
      path: 'C:/example/SE.metatorio', reads: [], writes: [], receipts: [], deferred: [],
    };
    const ipc = window.__TAURI_INTERNALS__, base = ipc.invoke;
    const pause = () => new Promise(resolve => probe.deferred.push(resolve));
    ipc.invoke = async (cmd, args) => {
      if (cmd === 'workspace_tabs') {
        const state = await base(cmd, args);
        state.tabs[0].file = {name:probe.path.split('/').pop(),binding:probe.path,protected:false};
        return state;
      }
      if (cmd === 'sync_document' && probe.replaced) {
        const frame = await base(cmd, args);
        for (const row of frame.context_generations) row[1]++;
        return frame;
      }
      if (cmd === 'machine_review') {
        probe.reads.push(structuredClone(args));
        const review = await base(cmd, probe.wrong ? { ...args, target: 3 } : args);
        probe.review = review;
        if (probe.hold) await pause();
        return review;
      }
      if (cmd !== 'dispatch') return base(cmd, args);
      if (args.message.scope === 'history') return base(cmd, args);
      if (args.message.scope !== 'disable-incompatible') throw Error('unexpected review command');
      probe.writes.push(structuredClone({message:args.message, expected:args.expected}));
      await pause();
      try {
        const receipt = await base(cmd, args);
        probe.receipts.push({ changed: receipt.changed, revision: receipt.revision });
        return receipt;
      } catch (error) {
        probe.receipts.push({ error: error.code });
        throw error;
      }
    };
  });
  await page.goto(url, { timeout: 60000 });
  const button = (name, root = page) => root.getByRole('button', { name, exact: true });
  const start = button('设备检查'), dialog = page.getByRole('dialog', { name: '设备检查' });
  await start.waitFor({ timeout: 60000 });
  page.setDefaultTimeout(9000);
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.probe.runtime = runtime;
  });
  const close = () => button('关闭设备检查', dialog).click();
  const row = id => dialog.getByLabel('选择机制 #' + id, { exact: true });
  const submit = n => button('确认禁用 ' + n + ' 条', dialog);
  const writes = () => page.evaluate(() => window.probe.writes);
  const rows = () => page.evaluate(() => window.probe.runtime.selectedScope.mechanics);
  const guard = () => page.evaluate(() => window.probe.runtime.captureEdit(1));
  const review = () => page.evaluate(() => window.probe.review);
  const receipts = () => page.evaluate(() => window.probe.receipts);
  const pending = () => page.waitForFunction(() => window.probe.deferred.length);
  const release = () => page.evaluate(() => window.probe.deferred.shift()());
  const disable = (target, mechanics) => ({ scope: 'disable-incompatible', action: { project: 1, target, mechanics } });
  const original = await rows();

  assert.deepEqual(await page.evaluate(() => window.probe.reads), []);
  await start.click();
  await row(2210).waitFor();
  assert.deepEqual(await page.evaluate(() => window.probe.reads), [{ project: 1, target: 2 }]);
  const { issues } = await review();
  assert.deepEqual(issues.map(issue => issue.mechanic), [2210, 1842, 1850]);
  assert.deepEqual(await dialog.getByRole('listitem').evaluateAll(items => items.map(i => i.dataset.diagnosticCode)),
    issues.map(issue => issue.diagnostic.code));
  assert.equal(await row(1357).count(), 0, 'compatible assembler');
  assert.equal(await row(1882).count(), 0, 'already disabled');
  assert.equal(await submit(0).isDisabled(), true);
  assert.match(await dialog.innerText(), /rocket-part/);
  assert.match(await dialog.innerText(), /SE\.metatorio/);
  assert.match(await dialog.innerText(), /无可行解/);
  await row(2210).check();
  await button('定位机制 #1842', dialog).click();
  await page.locator('[data-mechanic-row="1842"].highlighted').waitFor();
  assert.deepEqual(await writes(), []);

  // A closed read cannot replace a later review. A rejected target cannot
  // be silently redirected to the active factory.
  await page.evaluate(() => { Object.assign(window.probe, { hold: true, wrong: true }); });
  await start.click();
  await pending();
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
  await page.evaluate(() => { window.probe.hold = false; });
  await start.click();
  await dialog.getByText(/版本不符/).waitFor();
  await close();
  await page.evaluate(() => { window.probe.wrong = false; });
  await start.click();
  await row(1842).check();
  await release();
  await row(2210).check();
  if (process.env.MACHINE_REVIEW_SCREENSHOT) await page.screenshot({ path: process.env.MACHINE_REVIEW_SCREENSHOT });

  // A sibling write advances the global revision only. Do not rebase the
  // checked intent onto that newer receipt or issue one dispatch per row.
  const checked = (await review()).guard;
  await peerEdit(page, { scope: 'edit', action: {
    project: 1, target: 3, action: { 'set-name': { name: '精炼 2' } },
  } });
  const renamed = await guard();
  assert.equal(renamed.revision, checked.revision + 1);
  await submit(2).click();
  await pending();
  await page.keyboard.press('Control+z');
  await page.keyboard.press('Escape');
  await dialog.getByText(/正在提交/).waitFor();
  await release();
  await dialog.getByText(/已提交 2 条/).waitFor();
  await page.keyboard.press('Control+z');
  await close();
  assert.equal((await guard()).revision, renamed.revision + 1, 'modal shortcuts did not undo the submitted batch');
  assert.deepEqual(await writes(), [{ message: disable(2, [2210, 1842]), expected: checked }]);
  assert.deepEqual(await receipts(), [{ changed: true, revision: renamed.revision + 1 }]);
  const repaired = await rows();
  assert.deepEqual(repaired.map(m => m.enabled), [false, true, false, true, false]);
  assert.deepEqual(repaired[1], original[1], 'the compatible gear assembler is untouched');
  assert.deepEqual(repaired.map(m => m.mechanic), original.map(m => m.mechanic), 'disable preserves configurations');
  await button('撤销').click();
  await page.waitForFunction(() => window.probe.runtime.activeHistory?.redo && !window.probe.runtime.busy);
  assert.deepEqual(await rows(), original, 'one undo restores the entire batch');
  assert.equal(await page.evaluate(() => window.probe.runtime.document.projects[0].scopes[1].name), '精炼 2');

  // A game replacement can keep the same revision. A selection round trip
  // can even keep the entire document unchanged.
  await start.click();
  await row(2210).check();
  const replaceGame = replaced => page.evaluate(async replaced => {
    window.probe.replaced = replaced;
    await window.probe.runtime.refresh();
  }, replaced);
  await replaceGame(true);
  await dialog.getByRole('alert').waitFor();
  await close();
  await replaceGame(false);
  await start.click();
  await row(2210).check();
  await page.evaluate(async () => {
    await window.probe.runtime.selectScope({project:1,target:3});
    await window.probe.runtime.selectScope({project:1,target:2});
  });
  await dialog.getByText(/游戏数据已变化/).waitFor();
  await close();
  assert.equal((await writes()).length, 1);

  // Save As changes the destination without advancing the document version.
  await start.click();
  await row(1842).check();
  await page.evaluate(() => { window.probe.path = 'C:/example/moved.metatorio'; });
  await submit(1).click();
  await dialog.getByText(/保存路径/).waitFor();
  await close();
  assert.equal((await writes()).length, 1);

  // An external edit can remove a conflict before a read completes.
  await page.evaluate(() => { window.probe.hold = true; });
  await start.click();
  await pending();
  await peerEdit(page, disable(2, [2210]));
  await page.evaluate(() => { window.probe.hold = false; });
  await release();
  await dialog.getByText(/游戏数据已变化/).waitFor();
  assert.equal(await dialog.getByRole('checkbox').count(), 0);
  await close();

  await page.getByTitle('切换到工厂：星港').click();
  await start.click();
  await row(31).check();
  assert.match(await dialog.innerText(), /星港/);
  assert.match(await dialog.innerText(), /fulgora|雷神星/i);
  const universe = await rows();
  const first = await review();
  assert.deepEqual(first.issues.map(i => [i.mechanic, i.location.name]), [[30, 'nauvis'], [31, 'fulgora']]);
  await submit(1).click();
  await pending();
  // Advance the same scope after the button sent its request but before
  // Rust receives it. Its original guard must fail without disabling a row.
  await peerEdit(page, { scope: 'settings', action: { project: 1, target: 9,
    action: { 'set-value': { field: 'mining_productivity', value: 0.2 } } } });
  const newer = await guard();
  await release();
  await dialog.getByRole('alert').waitFor();
  assert.deepEqual((await receipts()).at(-1), { error: 'stale-edit' });
  assert.deepEqual(await guard(), newer);
  assert.deepEqual(await rows(), universe);
  await close();
  await start.click();
  await dialog.getByLabel('全选 2 条冲突').check();
  assert.deepEqual((await review()).guard, newer);
  await submit(2).click();
  await pending();
  await button('关闭窗口，在后台继续', dialog).click();
  await dialog.waitFor({ state: 'detached' });
  await release();
  await page.waitForFunction(() => !window.probe.runtime.busy);
  assert.deepEqual((await writes()).slice(1), [
    { message: disable(9, [31]), expected: first.guard },
    { message: disable(9, [30, 31]), expected: newer },
  ]);
  assert.deepEqual((await receipts()).at(-1), { changed: true, revision: newer.revision + 1 });
  const completed = await rows();
  assert.deepEqual(completed.map(m => m.enabled), [false, false, true]);
  assert.deepEqual(completed[2], universe[2], 'selecting all conflicts leaves a compatible local machine intact');
  await start.click();
  await dialog.getByText(/未发现已知兼容性冲突/).waitFor();
  assert.deepEqual((await review()).issues, []);
  await close();

  // Full selection and individual unchecked rows remain explicit across pages.
  await page.evaluate(() => window.probe.runtime.selectScope({project:1,target:10}));
  await start.click();
  await dialog.getByLabel('全选 52 条冲突').check();
  await page.setViewportSize({ width: 534, height: 400 });
  await button('下一页', dialog).click();
  await row(151).uncheck();
  if (process.env.MACHINE_REVIEW_NARROW_SCREENSHOT) await page.screenshot({ path: process.env.MACHINE_REVIEW_NARROW_SCREENSHOT });
  assert.equal(await submit(51).isEnabled(), true);
  assert.ok(await dialog.evaluate(d => d.scrollWidth <= d.clientWidth + 1 &&
    d.getBoundingClientRect().height <= window.innerHeight && d.querySelector('ul').clientHeight > 0));
  await button('上一页', dialog).click();
  assert.equal(await row(100).isChecked(), true);
  await button('取消', dialog).click();
  assert.equal((await writes()).length, 3);
  assert.deepEqual(errors, []);
  console.log('Machine review passed: explicit choices, locate, scope/guard checks, batch, undo, universe and stale previews.');
}).catch(error => { console.error(error); process.exitCode = 1; });
