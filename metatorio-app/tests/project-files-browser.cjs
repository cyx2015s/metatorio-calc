const { withBrowser } = require('./browser-harness.cjs');
const {seed, waitFor} = require('./mechanic-layout.cjs');
const {editSession} = require('./edit-session.cjs');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');

// Emulate only the OS inbox and pickers. Both sessions use the same events.
function fileDialogs(pending) {
  const api = window.__TAURI_INTERNALS__, callbacks = new Map();
  const {invoke, transformCallback} = api;
  let listener;
  api.transformCallback = callback => {
    const id = transformCallback(callback);
    callbacks.set(id, callback);
    return id;
  };
  window.__queueFiles = files => {pending.push(...files); callbacks.get(listener)?.({payload: null});};
  window.__opened = [];
  api.invoke = async (command, args = {}) => {
    if (command === 'plugin:event|listen' && args.event === 'project-open-requested') listener = args.handler;
    if (command === 'take_project_open_requests') return pending.splice(0);
    if (command === 'pick_project_file' || command === 'pick_project_save_path') return window.__pickedFile ?? null;
    const result = await invoke(command, args);
    if (command === 'open_project_file') window.__opened.push(result);
    return result;
  };
}

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5205) }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
    const errors = [];
    page.on('pageerror', error => errors.push(String(error)));
    await seed(page, 16);
    await page.addInitScript(fileDialogs, ['C:/工程/启动 文件.metatorio']);
    await page.addInitScript(() => {
      const doc = window.__layoutDocument, template = structuredClone(doc.projects[0]);
      const opened = new Map();
      const raw = window.__TAURI_INTERNALS__.invoke;
      let nextId = 100;
      window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
        if (command === 'sync_document') {
          const reply = await raw(command, args);
          reply.catalog_stamps = reply.catalog_stamps.filter(([id]) => id !== 'missing-context');
          reply.offline_generations = doc.projects.filter(p => p.context_id === 'missing-context').map(p => [p.id,0]);
          return {...reply, project_paths: [...opened].map(([path, [project]]) => [project, path])};
        }
        if (command === 'open_project_file') {
          const file = args.path;
          if (file.includes('损坏')) throw Error(`读取工程「${file}」失败：JSON 解析失败 line 2 column 4`);
          if (file.includes('等待')) await new Promise(resolve => window.__finishFileOpen = resolve);
          if (opened.has(file)) return {path: file, projects: opened.get(file), reused: true};
          const project = structuredClone(template);
          project.id = nextId++;
          project.name = file;
          project.scopes.forEach(factory => factory.id = {factory:nextId++});
          project.scopes.push({...structuredClone(project.scopes[0]), id: {factory:nextId++}});
          project.context_id = file.includes('缺失') ? 'missing-context' : file.includes('延迟目录') ? 'late-context' : 'test';
          doc.projects.push(project);
          opened.set(file, [project.id]);
          return {path: file, projects: [project.id], reused: false};
        }
        if (command === 'catalog_index' && args.contextId === 'missing-context') throw Error('对应的游戏数据不在缓存中');
        if (command === 'catalog_index' && args.contextId === 'late-context') {
          const index = await raw(command, args);
          return new Promise(resolve => window.__finishCatalog = () => resolve({...index, context_id: 'late-context'}));
        }
        return raw(command, args);
      };
    });
    await page.goto(url);
    const state = () => page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      return {project: runtime.selectedProjectId, factory: runtime.selectedTarget?.factory, name: runtime.selectedProject?.name,
        count: runtime.document?.projects.length ?? 0, opening: runtime.openingProjectPath, catalog: runtime.catalogIndex?.context_id, error: runtime.lastError};
    });
    await waitFor(async () => (await state()).name === 'C:/工程/启动 文件.metatorio' && !(await state()).opening, 600);
    const first = await state();
    assert.ok(first.factory != null, 'startup files select a factory');
    const secondFactory = await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      const {id:project, scopes} = runtime.selectedProject;
      await runtime.selectScope({project, target:scopes[1].id});
      return scopes[1].id.factory;
    });
    await page.evaluate(() => window.__queueFiles(['C:/工程/启动 文件.metatorio']));
    await waitFor(async () => await page.getByText(/此工程已打开，已切换到现有项目/).count() > 0);
    assert.equal((await state()).count, first.count);
    assert.equal((await state()).factory, secondFactory, 'reopening preserves the existing factory selection');
    await page.evaluate(() => window.__queueFiles(['C:/等待.metatorio']));
    await page.getByText(/正在打开工程：C:\/等待.metatorio/).waitFor();
    await waitFor(async () => await page.evaluate(() => !!window.__finishFileOpen));
    await page.evaluate(() => window.__finishFileOpen());
    await waitFor(async () => (await state()).name === 'C:/等待.metatorio' && !(await state()).opening);
    await page.evaluate(() => window.__queueFiles(['C:/损坏.metatorio', 'C:/正常.json']));
    await waitFor(async () => (await state()).name === 'C:/正常.json' && (await state()).error?.includes('损坏.metatorio'));
    assert.match((await state()).error, /line 2 column 4/);
    await page.evaluate(() => window.__queueFiles(['C:/缺失数据.metatorio']));
    await page.getByRole('button', {name: '选择游戏数据', exact: true}).waitFor();
    assert.ok((await state()).name.includes('缺失数据'), 'missing context does not lose the imported project');
    await page.getByRole('button', {name: '选择游戏数据', exact: true}).click();
    await page.getByRole('dialog', {name: '游戏数据与上下文', exact: true}).waitFor();
    await page.getByRole('button', {name: '关闭游戏数据'}).press('Escape');
    await page.getByRole('dialog', {name: '游戏数据与上下文'}).waitFor({state:'hidden'});
    await page.evaluate(() => window.__queueFiles(['C:/延迟目录.metatorio']));
    await waitFor(async () => await page.evaluate(() => !!window.__finishCatalog));
    await page.evaluate(() => window.__queueFiles(['C:/正常.json']));
    await waitFor(async () => (await state()).name === 'C:/正常.json');
    await page.evaluate(() => window.__finishCatalog());
    await page.waitForTimeout(100);
    assert.equal((await state()).catalog, 'test', 'an old context response cannot overwrite the current catalog');
    await page.evaluate(async () => {window.__pickedFile = 'C:/对话框.metatorio'; const {runtime} = await import('/src/lib/runtime/store.svelte.ts'); await runtime.openProject();});
    assert.equal((await state()).name, 'C:/对话框.metatorio', 'dialog opening uses the same typed loading path');
    await page.evaluate(async () => {window.__pickedFile = null; const {runtime} = await import('/src/lib/runtime/store.svelte.ts'); await runtime.openProject();});
    assert.equal((await state()).opening, null, 'cancelling a dialog clears busy state');
    assert.deepEqual(errors, []);
    await page.close();
    await protectedImports(browser, url);
    await fileStatus(browser, url);
    console.log('Project file browser passed: startup inbox, protected imports, save as, same-file focus, partial failures, missing context recovery and stale catalogs.');
}).catch(error => {console.error(error); process.exitCode = 1;});

async function protectedImports(browser, url) {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const dir = await fs.mkdtemp(path.join(await fs.realpath(os.tmpdir()), 'metatorio-projects-'));
  try {
    const projectFiles = ['冲突一', '正常', '冲突二', '修复副本'].map(name => path.join(dir, name + '.metatorio'));
    const [prices, clean, damaged, copy] = projectFiles;
    const file = (id, name, rows = {}) => JSON.stringify({
      schema_version: {game: 'factorio', requires: []},
      projects: [{id, name, context_id: 'test', factories: [{id: id + 1, name: '制造', ...rows}]}],
    });
    // Heat and HeatSupply bill the same purchase. The last legacy price was effective.
    const external_inputs = [{id: 13, flow: 'Heat', penalty: 7}, {id: 14, flow: 'HeatSupply', penalty: 3}];
    const normal = id => ({id, quality: 'normal'});
    const mechanics = ['iron-gear-wheel', 'copper-cable'].map(recipe => ({
      id: 23, enabled: true, mechanic: {type: 'recipe', recipe: normal(recipe), machine: normal('assembling-machine-2')},
    }));
    const original = file(21, '重复编号', {external_inputs, mechanics});
    await fs.writeFile(prices, file(11, '重复价格', {external_inputs}));
    await fs.writeFile(clean, file(31, '正常'));
    await fs.writeFile(damaged, original);
    await hiddenProjectRequests(browser, url, clean);
    await editSession(page, [{id: 1, name: '起始', factories: [{id: 2}]}], {projectFiles});
    await page.addInitScript(fileDialogs, [prices, clean]);
    await page.goto(url);
    await page.evaluate(async () => {window.editor = (await import('/src/lib/runtime/store.svelte.ts')).runtime;});
    const selected = name => page.waitForFunction(name =>
      !window.editor.openingProjectPath && window.editor.selectedProject?.name === name, name);
    const current = () => page.evaluate(() => {
      const rt = window.editor, p = rt.selectedProject, f = p.scopes[0];
      return {project: p.id, count: rt.document.projects.length, path: rt.projectSavePath(p.id),
        dirty: rt.projectUnsaved(p.id), prices: f.external_inputs.map(i => i.penalty),
        rows: f.mechanics.map(m => [m.id, m.enabled]), opened: window.__opened.at(-1)};
    });
    // A later clean open must not hide earlier repairs. Reopening the same
    // protected file must neither add a project nor duplicate its warnings.
    await selected('正常');
    const warnings = page.getByRole('alert').filter({hasText: '工程导入警告'});
    const first = warnings.getByText(path.basename(prices));
    await first.waitFor();
    const firstText = await first.innerText();
    const initial = await current();
    assert.ok(initial.path);
    await page.evaluate(files => window.__queueFiles(files), [prices, damaged]);
    await selected('重复编号');
    const repaired = await current();
    assert.equal(repaired.count, initial.count + 1);
    assert.equal(repaired.path, null);
    assert.deepEqual(repaired.prices, [3]);
    const codes = new Set(repaired.opened.notices.map(n => n.code));
    assert.ok(codes.has('merged-external-price') && codes.has('remapped-duplicate-id'));
    assert.equal(await first.innerText(), firstText);
    const displayed = await warnings.getByText(path.basename(damaged)).innerText();
    for (const {message} of repaired.opened.notices) assert.ok(displayed.includes(message), message);
    assert.match(await warnings.innerText(), /原件不会被自动覆盖/);
    const [[kept], [remapped]] = repaired.rows;
    assert.equal(kept, 23);
    assert.notEqual(remapped, kept);
    await page.locator(`[data-mechanic-row="${remapped}"]`).getByRole('switch').click();
    await page.waitForFunction(() => !window.editor.busy && !window.editor.selectedScope.mechanics[1].enabled);
    await page.evaluate(async files => {
      for (const file of files) await window.editor.openProjectPath(file);
    }, [clean, damaged]);
    const reopened = await current();
    assert.equal(reopened.opened.reused, true);
    assert.equal(reopened.project, repaired.project);
    assert.equal(reopened.count, repaired.count);
    assert.deepEqual(reopened.rows, [[kept, true], [remapped, false]]);
    assert.equal(reopened.dirty, true);
    assert.equal(await warnings.getByText(path.basename(damaged)).innerText(), displayed);
    await warnings.getByRole('button', {name: '关闭导入警告'}).click();
    await warnings.waitFor({state: 'detached'});

    const save = destination => page.evaluate(async path => {
      window.__pickedFile = path;
      return window.editor.saveCurrentProject();
    }, destination);
    await assert.rejects(save(damaged));
    assert.equal((await current()).path, null);
    assert.equal((await current()).dirty, true);
    assert.equal(await fs.readFile(damaged, 'utf8'), original);
    assert.equal(await save(copy), true);
    assert.equal((await current()).dirty, false);
    assert.equal(await fs.readFile(damaged, 'utf8'), original);
    const document = JSON.parse(await fs.readFile(copy, 'utf8'));
    assert.ok(document.schema_version.requires.includes('ordered-scopes'));
    const saved = document.projects[0].scopes[0].factory;
    assert.deepEqual(saved.external_inputs.map(i => i.penalty), [3]);
    assert.deepEqual(saved.mechanics.map(m => [m.id, m.enabled]), reopened.rows);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
    await fs.rm(dir, {recursive: true, force: true});
  }
}

// The project and its redo branch still exist when a native game is on top.
async function hiddenProjectRequests(browser, url, clean) {
  const page = await browser.newPage({viewport:{width:1340, height:920}});
  page.setDefaultTimeout(10000);
  try {
    await editSession(page, [{id:1, name:'原项目', factories:[{id:2, name:'起点'}]}], {projectFiles:[clean]});
    const {games} = JSON.parse(require('node:child_process').execFileSync(
      require('./rust-hosts.cjs').product(), ['games'], {windowsHide:true, maxBuffer:8*1024*1024}));
    await page.addInitScript(games => {
      const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
      api.invoke = (cmd, args) => cmd === 'game_capabilities' ? games : invoke(cmd, args);
    }, games);
    await page.addInitScript(fileDialogs, []);
    await page.goto(url);
    const button = name => page.getByRole('button',{name,exact:true});
    const open = button('打开游戏文档');
    await open.waitFor();
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      window.editor = runtime;
      await runtime.setFactoryName('恢复后的名称',{project:1,target:{factory:2}});
      await runtime.undo();
    });
    const workspace = () => page.evaluate(() => {
      const {document, selectedProject, selectedScope, activeHistory} = window.editor;
      return [document.projects.length, selectedProject.name, selectedScope.name, activeHistory?.redo != null];
    });
    assert.deepEqual(await workspace(), [1,'原项目','起点',true]);
    await open.click();
    const tabs = page.getByRole('navigation',{name:'已打开的文档'});
    const game = tabs.getByTitle('粘贴的文档',{exact:true});
    const original = tabs.getByTitle('原项目',{exact:true});
    const draft = page.getByLabel('或粘贴游戏文档');
    await draft.fill('另一份待处理的文档');
    await page.evaluate(file => window.__queueFiles([file]), clean);
    await button('忽略打开请求').waitFor();
    assert.deepEqual(await workspace(), [1,'原项目','起点',true]);
    await button('忽略打开请求').click();
    await original.click();
    await button('重做').click();
    await page.waitForFunction(() => window.editor.selectedScope.name === '恢复后的名称');
    await game.click();
    assert.equal(await draft.inputValue(),'另一份待处理的文档');
    await page.evaluate(file => window.__queueFiles([file]), clean);
    await button('在项目工作区打开').click();
    await page.waitForFunction(() => !window.editor.busy && window.editor.selectedProject.name === '正常');
    assert.equal((await workspace())[0],2);

    // Opening a project changes membership, with no local edit to undo.
    // Only the explicit workspace commands may remove and restore it.
    assert.ok(await button('撤销').isDisabled());
    const projectAction = async name => {
      await page.locator('.project-trigger').click();
      await page.getByRole('button', {name}).click();
    };
    await projectAction(/^撤销工作区操作/);
    await page.waitForFunction(() => !window.editor.busy && window.editor.document.projects.length === 1);
    assert.deepEqual(await workspace(), [1,'原项目','恢复后的名称',false]);
    await projectAction(/^重做工作区操作/);
    await page.waitForFunction(() => !window.editor.busy && window.editor.document.projects.length === 2);
    await tabs.getByTitle('正常',{exact:true}).waitFor();

    // The newest workspace operation still belongs to the other file.
    // Undoing the original project's name must keep both projects open.
    await original.click();
    await button('撤销').click();
    await page.waitForFunction(() => !window.editor.busy && window.editor.selectedScope.name === '起点');
    assert.deepEqual(await workspace(), [2,'原项目','起点',true]);
    await game.click();
    assert.equal(await draft.inputValue(),'另一份待处理的文档');
  } finally {
    await page.close();
  }
}

async function fileStatus(browser, url) {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 2);
  await page.addInitScript(() => {
    const doc = window.__layoutDocument;
    doc.projects.push({...structuredClone(doc.projects[0]), id: 7, name: '未另存的新项目'});
    const ipc = window.__TAURI_INTERNALS__, callbacks = new Map();
    const {invoke, transformCallback} = ipc;
    ipc.transformCallback = callback => {
      const id = transformCallback(callback);
      callbacks.set(id, callback);
      return id;
    };
    const s = window.__status = {revision: 1, dirty: [7], paths: [[1, 'old.metatorio']], pathReads: 0};
    ipc.invoke = async (command, args) => {
      if (command === 'plugin:event|listen' && args.event === 'document-changed')
        s.wake = payload => callbacks.get(args.handler)({payload});
      if (command === 'project_save_path') s.pathReads++;
      if (command === 'sync_document') {
        const sync = await invoke(command, args);
        const reply = {...sync, revision: s.revision, dirty_projects: s.dirty, project_paths: s.paths};
        if (args.base === s.revision) reply.update = {kind: 'current', base: args.base};
        if (s.hold) await new Promise(resolve => {s.release = resolve;});
        return reply;
      }
      if (command === 'pick_project_save_path') {
        if (s.holdPicker) await new Promise(resolve => {s.picked = resolve;});
        return s.cancel ? null : 'new.metatorio';
      }
      if (command === 'dispatch' && args.message.action?.['save-project']) {
        s.currentGuard = args.expected;
        return {revision: s.revision, changed: false, commands: [], created: {}, history: window.__layoutEdits.history};
      }
      if (command === 'dispatch' && args.message.action?.['save-project-as']) {
        const {project, path} = args.message.action['save-project-as'];
        if (s.holdPicker) {
          s.saveAsGuard = args.expected;
          throw {code: 'stale-edit', message: '保存对话框打开后项目已变更'};
        }
        const saved = s.revision;
        await new Promise(resolve => {s.finish = resolve;});
        s.paths = [...s.paths, [project, path]];
        return {revision: saved, changed: false, commands: [], created: {}, history: window.__layoutEdits.history};
      }
      return invoke(command, args);
    };
  });
  await page.goto(url);
  await page.locator('.mech-card').first().waitFor();
  const read = () => page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    return [runtime.projectSavePath(1), runtime.projectSavePath(7), !!document.querySelector('.project-trigger .unsaved-dot')];
  });
  assert.deepEqual(await read(), ['old.metatorio', null, false]);
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    await runtime.selectProject(7);
  });
  assert.deepEqual(await read(), ['old.metatorio', null, true]);
  await page.locator('.project-trigger').click();
  await page.getByRole('button', {name: /^另存为/}).click();
  await waitFor(() => page.evaluate(() => !!window.__status.finish));
  // A different client edits the same project during the disk write.
  await page.evaluate(() => {
    window.__layoutDocument.projects[1].name = '后来的编辑';
    const s = window.__status;
    s.wake(++s.revision);
  });
  await page.locator('.project-trigger').filter({hasText: '后来的编辑'}).waitFor();
  await page.evaluate(() => window.__status.finish());
  await page.getByText(/仍有未保存的更改/).waitFor();
  assert.deepEqual(await read(), ['old.metatorio', 'new.metatorio', true]);

  // A save and a conflict can wake the same revision. A delayed clean
  // publication must never overwrite the later dirty state or its path.
  await page.evaluate(() => {
    const s = window.__status;
    s.dirty = [];
    s.paths = [[1, 'old.metatorio'], [7, 'obsolete.metatorio']];
    s.hold = true;
    s.wake(null);
  });
  const held = () => waitFor(() => page.evaluate(() => !!window.__status.release));
  await held();
  await page.evaluate(() => {
    const s = window.__status;
    s.dirty = [7];
    s.paths = [[1, 'old.metatorio'], [7, 'external.metatorio']];
    s.wake(null);
    s.release();
    s.release = null;
  });
  await held();
  assert.deepEqual(await read(), ['old.metatorio', 'new.metatorio', true]);
  await page.evaluate(() => window.__status.release());
  await waitFor(async () => (await read())[1] === 'external.metatorio');
  assert.deepEqual(await read(), ['old.metatorio', 'external.metatorio', true]);
  await page.evaluate(() => {
    const s = window.__status;
    s.hold = false;
    s.dirty = [];
    s.wake(null);
  });
  await waitFor(async () => !(await read())[2]);
  const cancelled = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const before = runtime.lastError;
    window.__status.cancel = true;
    return [await runtime.saveProjectAs(), runtime.busy, before === runtime.lastError];
  });
  assert.deepEqual(cancelled, [false, false, true]);
  assert.deepEqual(await read(), ['old.metatorio', 'external.metatorio', false]);
  // The guard follows the user into the picker. A later edit or a
  // replacement workspace may reuse both the ID and revision.
  const expected = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const s = window.__status;
    const opened = runtime.captureEdit(7);
    await runtime.saveCurrentProject();
    s.cancel = false;
    s.holdPicker = true;
    s.saving = runtime.saveProjectAs().then(() => 'accepted', () => 'refused');
    return opened;
  });
  await waitFor(() => page.evaluate(() => !!window.__status.picked));
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const s = window.__status;
    s.revision++;
    window.__layoutDocument.projects[1].name = '在文件对话框期间编辑';
    await runtime.refresh();
    s.picked();
  });
  assert.equal(await page.evaluate(() => window.__status.saving), 'refused');
  assert.deepEqual(await page.evaluate(() => window.__status.currentGuard), expected);
  assert.deepEqual(await page.evaluate(() => window.__status.saveAsGuard), expected);
  assert.deepEqual(await read(), ['old.metatorio', 'external.metatorio', false]);
  // A malformed fallback must not partly advance the guard, clean state,
  // or default destination, even if its document body is otherwise valid.
  const rejected = await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const s = window.__status;
    const opened = runtime.captureEdit(7);
    const results = [];
    for (const [dirty, paths] of [
      [[7], [[7, 'a'], [7, 'b']]],
      [[7], [[77, 'wrong-project']]],
      [[7], [[7]]],
      [[7, 7], [[7, 'a']]],
      [[77], []],
    ]) {
      s.dirty = dirty;
      s.paths = paths;
      s.revision++;
      const accepted = await runtime.refresh().then(() => true, () => false);
      results.push([accepted, opened.revision === runtime.captureEdit(7).revision, runtime.projectSavePath(7), runtime.projectUnsaved(7)]);
    }
    return results;
  });
  assert.deepEqual(rejected, Array(5).fill([false, true, 'external.metatorio', false]));
  assert.equal(await page.evaluate(() => window.__status.pathReads), 0);
  assert.deepEqual(errors, []);
  await page.close();
}
