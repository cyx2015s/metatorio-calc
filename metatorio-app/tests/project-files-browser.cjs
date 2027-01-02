const { withBrowser } = require('./browser-harness.cjs');
const {editSession, fileDialogs} = require('./edit-session.cjs');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5205) }, async (browser, url) => {
  await protectedImports(browser, url);
  console.log('Project files passed: mixed tabs, startup, forwarding, partial failure, protected copy, picker and disk conflict.');
}).catch(error => {console.error(error); process.exitCode = 1;});

async function protectedImports(browser, url) {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  const dir = await fs.mkdtemp(path.join(await fs.realpath(os.tmpdir()), 'metatorio-projects-'));
  try {
    const projectFiles = ['冲突一', '正常', '冲突二', '修复副本', '损坏 文件'].map(name => path.join(dir, name + '.metatorio'));
    const [prices, clean, damaged, copy, broken] = projectFiles;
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
    await fs.writeFile(broken, '{');
    await hiddenProjectRequests(browser, url, clean);
    await editSession(page, [{id: 1, name: '起始', factories: [{id: 2}]}], {projectFiles});
    await page.addInitScript(fileDialogs, {files:projectFiles, pending:[broken, prices, clean]});
    await page.goto(url);
    await page.evaluate(async () => {window.editor = (await import('/src/lib/runtime/store.svelte.ts')).runtime;});
    const selected = name => page.waitForFunction(name =>
      !window.editor.openingProjectPath && window.editor.selectedProject?.name === name, name);
    const current = () => page.evaluate(async () => {
      const rt = window.editor, p = rt.selectedProject, f = p.scopes[0];
      const {documentTab} = await import('/src/lib/documents/session.svelte.ts');
      const {file, modified} = documentTab("factorio", p.id);
      return {project: p.id, count: rt.document.projects.length, path: file && !file.protected ? file.name : null,
        dirty: modified, prices: f.external_inputs.map(i => i.penalty),
        rows: f.mechanics.map(m => [m.id, m.enabled]), opened: window.__opened.at(-1)};
    });
    // A later clean open must not hide earlier repairs. Reopening the same
    // protected file must neither add a project nor duplicate its warnings.
    await selected('正常');
    await page.getByRole('alert').filter({hasText:'损坏 文件'}).getByRole('button').click();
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
    for (const [file,name] of [[clean,'正常'], [damaged,'重复编号']]) {
      await page.evaluate(file => { window.__pickedFile = file; }, file);
      await page.locator('.project-trigger').click();
      await page.getByRole('button', {name:'导入项目…'}).click();
      await selected(name);
    }
    const reopened = await current();
    assert.equal(reopened.opened.reused, true);
    assert.equal(reopened.project, repaired.project);
    assert.equal(reopened.count, repaired.count);
    assert.deepEqual(reopened.rows, [[kept, true], [remapped, false]]);
    assert.equal(reopened.dirty, true);
    assert.equal(await warnings.getByText(path.basename(damaged)).innerText(), displayed);
    await warnings.getByRole('button', {name: '关闭导入警告'}).click();
    await warnings.waitFor({state: 'detached'});

    const save = async (destination, conflict = false) => {
      await page.evaluate(path => { window.__pickedFile = path; }, destination);
      await page.getByRole('button', {name:'保存',exact:true}).click();
      await page.getByLabel('处理中').waitFor({state:'detached'});
      if (conflict) {
        const notice = page.getByRole('alert').filter({has:page.getByRole('button',{name:'知道了'})});
        await notice.waitFor();
        await notice.getByRole('button',{name:'知道了'}).click();
      }
    };
    await save(damaged, true);
    assert.equal((await current()).path, null);
    assert.equal((await current()).dirty, true);
    assert.equal(await fs.readFile(damaged, 'utf8'), original);
    await save(copy);
    assert.equal((await current()).dirty, false);
    assert.equal(await fs.readFile(damaged, 'utf8'), original);
    const document = JSON.parse(await fs.readFile(copy, 'utf8'));
    const saved = document.projects[0].scopes[0];
    assert.deepEqual(saved.external_inputs.map(i => i.penalty), [3]);
    assert.deepEqual(saved.mechanics.map(m => [m.id, m.enabled]), reopened.rows);
    // Editing the source outside the app must invalidate an ordinary save.
    await fs.writeFile(copy, 'edited elsewhere');
    await page.evaluate(() => window.editor.setFactoryName('继续编辑', {
      project:window.editor.selectedProjectId, target:window.editor.selectedTarget,
    }));
    await save(copy,true);
    assert.equal(await fs.readFile(copy, 'utf8'), 'edited elsewhere');
    assert.equal((await current()).dirty, true);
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
    await page.addInitScript(fileDialogs, {files:[clean]});
    await page.goto(url);
    const button = name => page.getByRole('button',{name,exact:true});
    const open = button('打开游戏文档');
    await page.locator(".factory-tabs").getByText("起点", {exact:true}).first().waitFor();
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      window.editor = runtime;
      await runtime.setFactoryName('恢复后的名称',{project:1,target:2});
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
    if (!await draft.isVisible()) await page.getByText('粘贴游戏文档',{exact:true}).click();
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
    await page.evaluate(file => window.__queueFiles([{game:null,source:file}]), clean);
    await page.getByLabel("选择文档加载器").selectOption("factorio");
    await page.locator(".inbox").getByRole("button", {name:"打开文档"}).click();
    await page.waitForFunction(() => !window.editor.busy && window.editor.selectedProject.name === '正常');
    assert.equal((await workspace())[0],2);

    // Opening a project changes membership, with no local edit to undo.
    // Only the explicit workspace commands may remove and restore it.
    assert.ok(await button('撤销').isDisabled());
    const projectAction = async name => {
      await page.locator('.project-trigger').click();
      await page.getByRole('button', {name}).click();
    };
    await projectAction(/^撤销跨项目历史/);
    await page.waitForFunction(() => !window.editor.busy && window.editor.document.projects.length === 1);
    assert.deepEqual(await workspace(), [1,'原项目','恢复后的名称',false]);
    await projectAction(/^重做跨项目历史/);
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
