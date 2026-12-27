// Exercise the real workspace and store. The IPC fixture never writes user files.
const assert = require('node:assert/strict');
const { withBrowser } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5365) }, async (browser, url) => {
  const page = await browser.newPage({ viewport: { width: 1600, height: 900 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 2);
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    const doc = window.__layoutDocument, a = doc.projects[0];
    a.name = '项目甲';
    a.factories[0].name = '甲工厂';
    a.universes = [];
    const b = structuredClone(a);
    b.id = 3;
    b.name = '项目乙';
    b.factories[0].id = 4;
    b.factories[0].name = '乙工厂';
    doc.projects.push(b);
    window.edits = [];
    let revision = 1, history = { can_undo: true, can_redo: false };
    let noteBase;
    window.addSessionNote = () => {
      noteBase = revision++;
      history = { can_undo: true, can_redo: false, undo_label: '临时标注' };
    };
    window.externalEdit = () => {
      a.factories[0].strict_source = !a.factories[0].strict_source;
      revision++;
    };
    api.invoke = async (command, args) => {
      if (command === 'sync_document')
        return { revision, history, session: 'browser', context_generations: [], dirty_projects: [], project_paths: [], offline_generations: [],
          solve_generations: window.__scopeVersions(doc, noteBase ?? revision),
          update: noteBase != null && args.base === revision - 1
            ? { kind: 'revision-only', base: args.base }
            : { kind: 'full', document: structuredClone(doc) } };
      if (command !== 'dispatch') return invoke(command, args);
      const { message, expected } = args, created = {};
      if (message.action?.action?.solve)
        return { revision, changed: false, created, commands: [], history };
      if (message.scope === 'history') {
        history = noteBase == null
          ? { can_undo: false, can_redo: true, focus: { project: b.id, factory: b.factories[0].id } }
          : { can_undo: message.action === 'redo', can_redo: message.action === 'undo' };
      } else {
        if (expected && expected.revision !== revision)
          throw Error('stale workspace edit');
        window.edits.push(args);
        const add = message.action.action?.['add-factory'];
        if (add) {
          created.factories = [7];
          a.factories.push({ ...structuredClone(a.factories[0]), id: 7, name: add.name });
          // An unrelated addition can arrive before the next snapshot.
          a.factories.push({ ...structuredClone(a.factories[0]), id: 8, name: '同步添加' });
        }
      }
      return { revision: ++revision, changed: true, created, commands: [], history };
    };
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const project = page.locator('.project-trigger');
  const openProjectAction = async name => {
    await project.click();
    await button(name).click();
  };
  await page.goto(url);
  await project.filter({ hasText: '项目甲' }).waitFor();
  await page.evaluate(async () => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    window.workspace = runtime;
  });
  const select = id => page.evaluate(id => window.workspace.selectProject(id), id);
  const edits = () => page.evaluate(() => window.edits.map(e => e.message.action));
  const modal = page.locator('.mini-modal');
  const name = modal.locator('input');
  const busyDone = () => page.waitForFunction(() => !window.workspace.busy);

  // Real global undo shortcut moves the selected project behind the modal.
  await openProjectAction('关闭项目…');
  await button('不保存关闭').focus();
  await page.keyboard.press('Control+z');
  await project.filter({ hasText: '项目乙' }).waitFor();
  assert.match(await modal.innerText(), /项目甲/);
  await button('不保存关闭').click();
  await page.getByText(/当前项目已切换/).first().waitFor();
  assert.deepEqual(await edits(), [], 'never discard B from the dialog for A');

  // An external file open can also change the selection without a keypress.
  for (const open of [
    () => openProjectAction('重命名项目…'),
    () => button('新建工厂').click(),
    () => button('新建宇宙工厂').click(),
  ]) {
    await select(1);
    await open();
    await name.fill('旧草稿');
    await select(3);
    await name.press('Enter');
    await modal.waitFor({ state: 'hidden' });
    assert.deepEqual(await edits(), [], 'no dialog may redirect a draft to B');
  }

  // Stale intent must not be rebound to a newer revision of the SAME project.
  const changeBehindDialog = () => page.evaluate(async () => {
    window.externalEdit();
    await window.workspace.refresh();
  });
  await select(1);
  await openProjectAction('关闭项目…');
  await changeBehindDialog();
  await button('保存并关闭').click();
  await busyDone();
  assert.deepEqual(await edits(), [], 'a stale save-and-close is also rejected');
  await button('甲工厂').click({ button: 'right' });
  await changeBehindDialog();
  await button('删除工厂…').click();
  await modal.getByText('删除', { exact: true }).click();
  await busyDone();
  assert.deepEqual(await edits(), [], 'deletion keeps the guard captured at menu open');

  // A fresh action remains valid. Follow the receipt, never the last array item.
  await button('新建工厂').click();
  await name.fill('我的新工厂');
  await name.press('Enter');
  await busyDone();
  assert.equal(await page.evaluate(() => window.workspace.selectedFactoryId), 7);
  await openProjectAction('重命名项目…');
  await name.fill('新名称');
  await name.press('Enter');
  await busyDone();
  await openProjectAction('关闭项目…');
  await button('不保存关闭').click();
  await busyDone();
  const [created, renamed, closed] = await edits();
  assert.equal(created.action['add-factory'].name, '我的新工厂');
  assert.equal(renamed.action['set-name'].name, '新名称');
  assert.deepEqual(closed, { 'close-project': { project: 1, decision: 'discard' } });
  assert.deepEqual(await page.evaluate(() => window.edits.map(e => e.expected?.project)), [1, 1, 1]);
  // Session-only history updates the publication and buttons, never the
  // selected document. Above, a real document focus still moved us to B.
  await select(3);
  await busyDone();
  const steps = await page.evaluate(async () => {
    const r = window.workspace, doc = r.document, start = r.captureEdit(3).revision;
    window.addSessionNote();
    await r.refresh();
    const seen = [];
    for (const step of ['undo', 'redo']) {
      await r[step]();
      seen.push([r.captureEdit(3).revision - start, r.document === doc, r.selectedProjectId, r.selectedFactoryId]);
    }
    return seen;
  });
  assert.deepEqual(steps, [[2, true, 3, 4], [3, true, 3, 4]]);
  assert.deepEqual(errors, []);
  await page.close();
  await environmentControls(browser, url);
  console.log('Workspace dialogs passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });

// The selector outlives the click that opened it. A native checkbox, in
// contrast, has no draft but flips the DOM before the host can reject it.
async function environmentControls(browser, url) {
  const page = await browser.newPage({ viewport: { width: 1600, height: 900 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 2);
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    const doc = window.__layoutDocument, project = doc.projects[0], factory = project.factories[0];
    project.factories.push({ ...structuredClone(factory), id: 3, name: '另一个工厂' });
    project.universes = [{ id: 2, name: '同号宇宙', mechanics: [], targets: [], external_inputs: [],
      target_expressions: [], strict_source: true, strict_sink: true }];
    const probe = window.probe = { revision: 1, game: 5, requests: [] };
    api.invoke = async (command, args) => {
      if (command === 'catalog_index') {
        const index = structuredClone(await invoke(command, args));
        for (const [kind, name] of [['planet', 'gleba'], ['surface', 'orbit']]) {
          index.entries.push({ ...index.entries[0], kind, name, localized_name: name });
        }
        return index;
      }
      if (command === 'sync_document') return {
        ...await invoke(command, args), revision: probe.revision, context_generations: [[1, probe.game]],
        solve_generations: window.__scopeVersions(doc, probe.revision),
      };
      if (command === 'solve_universe') return {
        project: 1, universe: 2, revision: probe.revision, report: { context_generation: probe.game },
        status: { solved: { cost: 0, mechanics: [], flows: [] } },
      };
      const action = args?.message?.action?.action;
      if (command !== 'dispatch' || !action || action.solve) return invoke(command, args);
      probe.requests.push(structuredClone(args));
      const { project: id, factory: local, target } = args.message.action, { expected } = args;
      if (id !== 1 || expected?.project !== id || expected.session !== 'browser'
          || expected.revision !== probe.revision || expected.context_generation !== probe.game) {
        throw { code: 'stale-edit', message: '环境已改变' };
      }
      if (probe.hold) {
        probe.hold = false;
        await new Promise(resolve => { probe.release = resolve; });
        throw Error('延迟拒绝');
      }
      if (probe.reject) throw Error('约束写入失败');
      if (action.context) {
        const row = project.factories.find(f => f.id === local);
        Object.assign(row.settings, Object.values(action.context)[0]);
      } else {
        const row = target.universe != null ? project.universes.find(u => u.id === target.universe)
          : project.factories.find(f => f.id === target.factory);
        if ('set-strict-source' in action) row.strict_source = action['set-strict-source'].strict;
        else row.strict_sink = action['set-strict-sink'].strict;
      }
      return { revision: ++probe.revision, changed: true, created: {}, commands: [],
        history: { can_undo: true, can_redo: false } };
    };
  });
  await page.goto(url);
  const panel = page.locator('details.panel').filter({ hasText: '环境与约束' });
  await panel.locator('summary').click();
  await page.evaluate(async () => {
    window.probe.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  const done = () => page.waitForFunction(() => !window.probe.runtime.busy);
  const select = id => page.evaluate(id => window.probe.runtime.selectFactory(id), id);
  const requests = () => page.evaluate(() => window.probe.requests);
  const open = name => panel.getByRole('button', { name }).click();
  const pick = async name => {
    await page.locator('.sg-items > button[aria-label="' + name + '"]').click();
    await done();
  };
  await open(/^星球：/);
  await select(3);
  await pick('gleba');
  await open(/^地表：/);
  await select(2);
  await select(3);
  await pick('orbit');
  await select(2);
  await open(/^地表：/);
  await page.evaluate(() => window.probe.runtime.selectUniverse(2));
  await pick('orbit');
  assert.deepEqual(await requests(), [], 'switched, ABA and same-ID universe pickers expire');

  await select(2);
  await panel.locator('summary').click();
  for (const [field, value, guard] of [['revision', 3, 'revision'], ['game', 6, 'context_generation']]) {
    await open(/^星球：/);
    await page.evaluate(async ({ field, value }) => {
      // A write/undo pair can restore the same data under a later revision.
      window.probe[field] = value;
      await window.probe.runtime.refresh();
    }, { field, value });
    await pick('gleba');
    assert.equal((await requests()).at(-1).expected[guard], field === 'revision' ? 1 : 5);
    assert.equal(await page.evaluate(() => window.probe.runtime.lastDiagnostic?.code), 'stale-edit');
    assert.equal(await page.evaluate(() => window.probe.runtime.selectedFactory.settings.planet), 'nauvis');
  }
  for (const [label, key, name] of [['星球', 'planet', 'gleba'], ['地表', 'surface', 'orbit']]) {
    await open(new RegExp('^' + label + '：'));
    await pick(name);
    const current = () => page.evaluate(key => window.probe.runtime.selectedFactory.settings[key], key);
    assert.equal(await current(), name);
    await panel.getByTitle('清除' + label).click();
    await done();
    assert.equal(await current(), null);
  }

  const checkboxes = panel.getByRole('checkbox');
  // A pending native toggle must not carry over into B when A and B have
  // the same published value. The two panels otherwise reuse the same DOM.
  await page.evaluate(() => { window.probe.hold = true; });
  await checkboxes.first().click();
  await page.waitForFunction(() => !!window.probe.release);
  await select(3);
  assert.equal(await checkboxes.first().isChecked(), true);
  await page.evaluate(() => window.probe.release());
  await done();
  await select(2);
  for (const target of [{ factory: 2 }, { universe: 2 }]) {
    if (target.universe) {
      await page.evaluate(() => window.probe.runtime.selectUniverse(2));
      await panel.locator('summary').click();
    }
    for (const index of [0, 1]) {
      for (const reject of [true, false]) {
        await page.evaluate(reject => { window.probe.reject = reject; }, reject);
        const control = checkboxes.nth(index);
        await control.click();
        await done();
        assert.deepEqual((await requests()).at(-1).message.action.target, target);
        assert.equal(await control.isChecked(), reject, 'render the accepted value, or restore it on rejection');
      }
    }
  }
  assert.deepEqual(errors, []);
  await page.close();
}
