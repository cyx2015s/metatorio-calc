const { withBrowser } = require('./browser-harness.cjs');
const {seed, waitFor} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5205) }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
    const errors = [];
    page.on('pageerror', error => errors.push(String(error)));
    await seed(page, 16);
    await page.addInitScript(() => {
      const doc = window.__layoutDocument, template = structuredClone(doc.projects[0]);
      const pending = ['C:/工程/启动 文件.metatorio'], opened = new Map(), callbacks = new Map();
      const transform = window.__TAURI_INTERNALS__.transformCallback;
      window.__TAURI_INTERNALS__.transformCallback = callback => {const id = transform(callback); callbacks.set(id, callback); return id;};
      const raw = window.__TAURI_INTERNALS__.invoke;
      let listener, nextId = 100;
      window.__fileCalls = [];
      window.__queueFiles = files => {pending.push(...files); callbacks.get(listener)?.({payload: null});};
      window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
        if (command === 'plugin:event|listen' && args.event === 'project-open-requested') listener = args.handler;
        if (command === 'take_project_open_requests') return pending.splice(0);
        if (command === 'pick_project_file') return window.__pickedFile ?? null;
        if (command === 'sync_document') {
          const reply = await raw(command, args);
          reply.catalog_stamps = reply.catalog_stamps.filter(([id]) => id !== 'missing-context');
          reply.offline_generations = doc.projects.filter(p => p.context_id === 'missing-context').map(p => [p.id,0]);
          return {...reply, project_paths: [...opened].map(([path, [project]]) => [project, path])};
        }
        if (command === 'open_project_file') {
          const file = args.path;
          window.__fileCalls.push(file);
          if (file.includes('损坏')) throw Error(`读取工程「${file}」失败：JSON 解析失败 line 2 column 4`);
          if (file.includes('等待')) await new Promise(resolve => window.__finishFileOpen = resolve);
          if (file.includes('冲突')) {
            const project = {...structuredClone(template), id:nextId++, name:file};
            const warning = '外部输入价格冲突，已合并重复来源。';
            const notices = [warning, warning].map(message => ({code:'merged-external-price', message}));
            if (file.includes('冲突二')) {
              // Only Rust reads the damaged file. Its published sibling IDs
              // are already unique, and this open has no in-place save path.
              project.factories[0].mechanics[1].id = 8001;
              notices.push({code:'remapped-duplicate-id', message:'生产单元同级编号重复，已重新分配编号，请核对后另存。'});
            }
            doc.projects.push(project);
            return {path:file, projects:[project.id], reused:false, notices};
          }
          if (opened.has(file)) return {path: file, projects: opened.get(file), reused: true};
          const project = structuredClone(template);
          project.id = nextId++;
          project.name = file;
          project.factories.forEach(factory => factory.id = nextId++);
          project.factories.push({...structuredClone(project.factories[0]), id: nextId++});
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
      return {project: runtime.selectedProjectId, factory: runtime.selectedFactoryId, name: runtime.selectedProject?.name,
        count: runtime.document?.projects.length ?? 0, opening: runtime.openingProjectPath, catalog: runtime.catalogIndex?.context_id, error: runtime.lastError};
    });
    await waitFor(async () => (await state()).name === 'C:/工程/启动 文件.metatorio' && !(await state()).opening, 600);
    const first = await state();
    assert.ok(first.factory != null, 'startup files select a factory');
    const secondFactory = await page.evaluate(async () => {const {runtime} = await import('/src/lib/runtime/store.svelte.ts'); const id = runtime.selectedProject.factories[1].id; await runtime.selectFactory(id); return id;});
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
    // A later successful open (including a separate OS request) must not hide an import warning.
    const warnings = page.getByRole('alert').filter({hasText: '工程导入警告'});
    await page.evaluate(() => window.__queueFiles(['C:/冲突一.metatorio', 'C:/正常.json']));
    await waitFor(async () => (await state()).name === 'C:/正常.json' && !(await state()).opening);
    await warnings.getByText(/冲突一\.metatorio/).waitFor();
    await page.evaluate(() => window.__queueFiles(['C:/冲突一.metatorio', 'C:/冲突二.metatorio']));
    await warnings.getByText(/冲突二\.metatorio/).waitFor();
    const warningText = await warnings.innerText();
    assert.match(warningText, /冲突一\.metatorio/);
    assert.equal(warningText.match(/外部输入价格冲突/g).length, 2);
    assert.equal(warningText.match(/同级编号重复/g).length, 1);
    assert.match(warningText, /原件不会被自动覆盖/);
    await waitFor(async () => (await state()).name === 'C:/冲突二.metatorio' && !(await state()).opening);
    assert.deepEqual(await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      const project = runtime.selectedProject;
      return [project.factories[0].mechanics[1].id, runtime.projectSavePath(project.id)];
    }), [8001, null]);
    await warnings.getByRole('button', {name: '关闭导入警告'}).click();
    await warnings.waitFor({state: 'detached'});
    assert.deepEqual(errors, []);
    await page.close();
    await fileStatus(browser, url);
    console.log('Project file browser passed: startup inbox, OS requests, loading, same-file focus, partial failures, missing context recovery, stale catalogs and dialog reuse.');
}).catch(error => {console.error(error); process.exitCode = 1;});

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
        return {revision: s.revision, changed: false, commands: [], created: {}, history: {can_undo: true, can_redo: false}};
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
        return {revision: saved, changed: false, commands: [], created: {}, history: {can_undo: true, can_redo: false}};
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
