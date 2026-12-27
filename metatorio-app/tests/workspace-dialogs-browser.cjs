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
    window.externalEdit = () => {
      a.factories[0].strict_source = !a.factories[0].strict_source;
      revision++;
    };
    api.invoke = async (command, args) => {
      if (command === 'sync_document')
        return { revision, history, session: 'browser', context_generations: [], dirty_projects: [], project_paths: [], offline_generations: [],
          solve_generations: window.__scopeVersions(doc, revision),
          update: { kind: 'full', document: structuredClone(doc) } };
      if (command !== 'dispatch') return invoke(command, args);
      const { message, expected } = args, created = {};
      if (message.action?.action?.solve)
        return { revision, changed: false, created, commands: [], history };
      if (message.scope === 'history') {
        history = { can_undo: false, can_redo: true, focus: { project: b.id, factory: b.factories[0].id } };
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
  assert.deepEqual(errors, []);
  console.log('Workspace dialogs passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });
