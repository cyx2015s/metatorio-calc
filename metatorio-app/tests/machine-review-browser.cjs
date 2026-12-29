// Chromium drives the actual review dialog and generated IPC. Rust owns the
// compatibility rules. This fixture supplies conflicts and published snapshots.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5391) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1500, height: 840 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await seed(page, 5);
  await page.addInitScript(() => {
    const doc = window.__layoutDocument, p = doc.projects[0], f = p.factories[0];
    f.name = '铸造';
    f.mechanics.forEach((m, i) => { m.id = [2210, 1357, 1842, 1850, 1882][i]; });
    f.mechanics[4].enabled = false;
    p.factories.push({ ...structuredClone(f), id: 3, name: '精炼', mechanics: [] });
    const u = { id: 9, name: '星港', targets: [], target_expressions: [], external_inputs: [],
      mechanics: ['nauvis', 'fulgora'].map((name, i) => ({ id: 30 + i, enabled: true,
        location: { kind: 'planet', name }, mechanic: structuredClone(f.mechanics[0].mechanic),
      })),
    };
    p.universes = [u];
    const probe = window.probe = { revision: 10, game: 5, path: 'C:/example/SE.metatorio',
      reads: [], writes: [], undos: 0, deferred: [] };
    const guard = () => ({ session: 'review', project: p.id, revision: probe.revision, context_generation: probe.game });
    const diagnostic = message => ({ code: 'incompatible-machine', message, no_provider: [], no_consumer: [], flows: [] });
    const ipc = window.__TAURI_INTERNALS__, base = ipc.invoke;
    window.__catalogSource = () => ({session:'review', installation:probe.game});
    // Solver stamps advance per scope, independently of the global
    // publication. In particular, renaming a sibling does not invalidate
    // the checked rows or the draft's original guard.
    const stamps = new Map();
    function versions() {
      const current = window.__scopeVersions(doc);
      for (const entry of current) {
        const [, target] = entry;
        const kind = 'factory' in target ? 'factories' : 'universes';
        const id = target.factory ?? target.universe, key = kind + '/' + id;
        const rows = JSON.stringify(p[kind].find(scope => scope.id === id).mechanics);
        if (stamps.get(key)?.rows !== rows) stamps.set(key, {rows, since: probe.revision});
        entry[2] = stamps.get(key).since;
      }
      return current;
    }
    let previous;
    const history = () => ({ can_undo: !!previous, can_redo: false, undo_label: previous && '禁用冲突设备' });
    ipc.invoke = async (cmd, args) => {
      if (cmd === 'project_save_path') return probe.path;
      if (cmd === 'sync_document') return {
        ...window.__catalogFrame(), revision: probe.revision, history: history(), context_generations: [[1, probe.game]],
        dirty_projects: [], project_paths: probe.path ? [[p.id, probe.path]] : [], offline_generations: [],
        solve_generations: versions(),
        update: { kind: 'full', document: structuredClone(doc) },
      };
      if (cmd === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{
        project: 1, universe: 9, revision: probe.revision, report: { context_generation: probe.game },
        status: { status: 'solved', cost: 0, mechanics: [], flows: [] },
      }};
      if (cmd === 'machine_review') {
        probe.reads.push(structuredClone(args));
        const target = args.target;
        const rows = target.universe ? u.mechanics : f.mechanics;
        const issues = rows.filter(m => m.enabled && m.id !== 1357).map(m => ({
          mechanic: m.id, location: m.location ?? null,
          diagnostic: diagnostic(m.id === 2210 ? '设备固定使用配方 rocket-part' : '制造类别不匹配'),
        }));
        const result = { guard: guard(), target: probe.wrong ? { factory: 3 } : target, issues };
        if (probe.hold) await new Promise(resolve => probe.deferred.push(resolve));
        return result;
      }
      if (cmd !== 'dispatch') return base(cmd, args);
      const { message } = args;
      if (message.scope === 'disable-incompatible') {
        probe.writes.push(structuredClone(args));
        if (probe.reject) throw { ...diagnostic('设备草稿冲突，请重新检查。'), code: 'stale-edit' };
        if (probe.delayWrite) await new Promise(resolve => probe.deferred.push(resolve));
        const owner = message.action.target.universe ? u : f;
        previous = { owner, rows: structuredClone(owner.mechanics) };
        owner.mechanics.forEach(m => { if (message.action.mechanics.includes(m.id)) m.enabled = false; });
      } else if (message.scope === 'history' && message.action === 'undo') {
        probe.undos++;
        previous.owner.mechanics = previous.rows;
        previous = null;
      } else {
        return { changed: false, revision: probe.revision, history: history(), commands: [], created: {} };
      }
      return { changed: true, revision: ++probe.revision, history: history(), commands: [], created: {} };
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
  const enabled = () => page.evaluate(() => window.probe.runtime.selectedScope.mechanics.map(m => m.enabled));
  const release = () => page.evaluate(() => window.probe.deferred.shift()());
  const expected = (target, mechanics, revision, context_generation = 5) => ({
    message: { scope: 'disable-incompatible', action: { project: 1, target, mechanics } },
    expected: { session: 'review', project: 1, revision, context_generation },
  });

  assert.deepEqual(await page.evaluate(() => window.probe.reads), []);
  await start.click();
  await row(2210).waitFor();
  assert.deepEqual(await page.evaluate(() => window.probe.reads), [{ project: 1, target: { factory: 2 } }]);
  assert.equal(await dialog.getByRole('listitem').count(), 3);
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
  await page.waitForFunction(() => window.probe.deferred.length);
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
  await page.evaluate(async () => {
    window.__layoutDocument.projects[0].factories[1].name = '精炼 2';
    window.probe.revision++;
    window.probe.delayWrite = true;
    await window.probe.runtime.refresh();
  });
  await submit(2).click();
  await page.waitForFunction(() => window.probe.deferred.length);
  await page.keyboard.press('Control+z');
  await page.keyboard.press('Escape');
  await dialog.getByText(/正在提交/).waitFor();
  await release();
  await dialog.getByText(/已提交 2 条/).waitFor();
  await page.keyboard.press('Control+z');
  assert.equal(await page.evaluate(() => window.probe.undos), 0);
  await close();
  assert.deepEqual(await writes(), [expected({ factory: 2 }, [2210, 1842], 10)]);
  assert.deepEqual(await enabled(), [false, true, false, true, false]);
  await button('撤销').click();
  await page.waitForFunction(() => window.probe.undos === 1 && !window.probe.runtime.busy);
  assert.deepEqual(await enabled(), [true, true, true, true, false]);

  // A game replacement can keep the same revision. A selection round trip
  // can even keep the entire document unchanged.
  await start.click();
  await row(2210).check();
  await page.evaluate(async () => {
    window.probe.game++;
    window.probe.delayWrite = false;
    await window.probe.runtime.refresh();
  });
  await dialog.getByText(/游戏数据已变化/).waitFor();
  await close();
  await start.click();
  await row(2210).check();
  await page.evaluate(async () => {
    await window.probe.runtime.selectFactory(3);
    await window.probe.runtime.selectFactory(2);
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
  await page.waitForFunction(() => window.probe.deferred.length);
  await page.evaluate(async () => {
    window.__layoutDocument.projects[0].factories[0].mechanics[0].enabled = false;
    window.probe.hold = false;
    window.probe.revision++;
    await window.probe.runtime.refresh();
  });
  await release();
  await dialog.getByText(/游戏数据已变化/).waitFor();
  assert.equal(await dialog.getByRole('checkbox').count(), 0);
  await close();

  await page.getByTitle('切换到宇宙工厂：星港').click();
  await start.click();
  await row(31).check();
  assert.match(await dialog.innerText(), /星港/);
  assert.match(await dialog.innerText(), /fulgora|雷神星/i);
  await page.evaluate(() => { window.probe.reject = true; });
  await submit(1).click();
  await dialog.getByText(/设备草稿冲突/).waitFor();
  assert.deepEqual(await enabled(), [true, true]);
  await close();
  await page.evaluate(() => { window.probe.reject = false; window.probe.delayWrite = true; });
  await start.click();
  await dialog.getByLabel('全选 2 条冲突').check();
  await submit(2).click();
  await page.waitForFunction(() => window.probe.deferred.length);
  await button('关闭窗口，在后台继续', dialog).click();
  await dialog.waitFor({ state: 'detached' });
  await release();
  await page.waitForFunction(() => !window.probe.runtime.busy);
  assert.deepEqual((await writes()).slice(1), [
    expected({ universe: 9 }, [31], 14, 6), expected({ universe: 9 }, [30, 31], 14, 6),
  ]);
  assert.deepEqual(await enabled(), [false, false]);
  await start.click();
  await dialog.getByText(/未发现已知兼容性冲突/).waitFor();
  await close();

  // Full selection and individual unchecked rows remain explicit across pages.
  await page.evaluate(async () => {
    const u = window.__layoutDocument.projects[0].universes[0];
    const row = u.mechanics[0];
    u.mechanics = Array.from({ length: 52 }, (_, i) => ({ ...structuredClone(row), id: i + 100, enabled: true }));
    window.probe.revision++;
    await window.probe.runtime.refresh();
  });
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
