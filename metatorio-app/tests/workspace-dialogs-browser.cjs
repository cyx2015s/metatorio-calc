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
    a.scopes[0].name = '甲工厂';
    const b = structuredClone(a);
    b.id = 3;
    b.name = '项目乙';
    b.scopes[0].id = 4;
    b.scopes[0].name = '乙工厂';
    doc.projects.push(b);
    window.edits = [];
    const {projectHistory} = window.__layoutEdits;
    let revision = 1, history = window.__layoutEdits.history;
    let noteBase, session = 'browser';
    window.__catalogSource = () => ({session});
    window.mountPeers = () => {
      // A direct World mount may reuse scope IDs across projects. File import
      // normally rekeys them, so attach the snapshot directly.
      noteBase = undefined;
      history = window.__layoutEdits.history;
      session = 'mounted';
      revision = 0;
      doc.projects = [a, b];
      for (const project of [a, b]) {
        project.scopes.push({ id: 17, discover_sites:true, settings:{planet:null,surface:null}, name: '宇宙', mechanics: [], targets: [], external_inputs: [],
          target_expressions: [], strict_source: true, strict_sink: true });
        project.scopes.push({ ...structuredClone(project.scopes[0]), id: 18, name: '同号工厂' });
      }
    };
    window.showPeer = open => { doc.projects = open ? [a, b] : [b]; revision++; };
    window.addSessionNote = () => {
      noteBase = revision++;
      history = projectHistory(b.id, '临时标注');
    };
    window.externalEdit = () => {
      a.scopes[0].strict_source = !a.scopes[0].strict_source;
      revision++;
    };
    api.invoke = async (command, args) => {
      if (command === 'sync_document')
        return { revision, history, ...window.__catalogFrame(), context_generations: [], offline_generations: [],
          solve_generations: window.__scopeVersions(doc, noteBase ?? revision),
          update: noteBase != null && args.base === revision - 1
            ? { kind: 'revision-only', base: args.base }
            : { kind: 'full', document: structuredClone(doc) } };
      if (command === 'solve_scope' && args.target === 17) return {session,scope:args.target,
        project: args.project, revision, report: {},
        status: { status: 'solved', cost: args.project, mechanics: [], flows: [] },
      };
      if (command !== 'dispatch') return invoke(command, args);
      const { message, expected } = args, created = {};
      if (message.scope === 'history') {
        const {project, action} = message.action;
        if (noteBase == null || project !== b.id || !['undo', 'redo'].includes(action))
          throw Error('expected project B session history');
        history = action === 'undo'
          ? projectHistory(b.id, null, '临时标注')
          : projectHistory(b.id, '临时标注');
      } else {
        if (expected?.session !== session || expected.revision !== revision || expected.project !== a.id)
          throw Error('stale workspace edit');
        const action = message.scope === 'project' && message.action.project === a.id && message.action.action;
        const add = action?.['add-factory'];
        const close = message.scope === 'application' && message.action['close-project'];
        if (add) {
          created.scopes = [7];
          a.scopes.push({ ...structuredClone(a.scopes[0]), id: 7, name: add.name });
          // An unrelated addition can arrive before the next snapshot.
          a.scopes.push({ ...structuredClone(a.scopes[0]), id: 8, name: '同步添加' });
        } else if (action?.['set-name']) a.name = action['set-name'].name;
        else if (close?.project === a.id && close.decision === 'discard') doc.projects = [b];
        else throw Error('Unexpected workspace edit: ' + JSON.stringify(message));
        window.edits.push(args);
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

  // A project switch behind the modal must not redirect a close request.
  await openProjectAction('关闭项目…');
  await button('不保存关闭').focus();
  await select(3);
  await project.filter({ hasText: '项目乙' }).waitFor();
  assert.match(await modal.innerText(), /项目甲/);
  await button('不保存关闭').click();
  await page.getByText(/当前项目已切换/).first().waitFor();
  assert.deepEqual(await edits(), [], 'never discard B from the dialog for A');

  // The other drafts must also retain their original destination.
  for (const open of [
    () => openProjectAction('重命名项目…'),
    () => button('新建工厂').click(),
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
  assert.equal(await page.evaluate(() => window.workspace.selectedTarget), 7);
  await openProjectAction('重命名项目…');
  await name.fill('新名称');
  await name.press('Enter');
  await busyDone();
  assert.equal(await page.evaluate(() => window.workspace.selectedProject.name), '新名称');
  await openProjectAction('关闭项目…');
  await button('不保存关闭').click();
  await busyDone();
  assert.deepEqual(await page.evaluate(() => window.workspace.document.projects.map(p => p.id)), [3]);
  const [created, renamed, closed] = await edits();
  assert.equal(created.action['add-factory'].name, '我的新工厂');
  assert.equal(renamed.action['set-name'].name, '新名称');
  assert.deepEqual(closed, { 'close-project': { project: 1, decision: 'discard' } });
  assert.deepEqual(await page.evaluate(() => window.edits.map(e => e.expected?.project)), [1, 1, 1]);
  // A session-only entry for B belongs to B's shortcuts even though the
  // document projection has not changed.
  await select(3);
  await busyDone();
  await page.evaluate(async () => {
    window.beforeNote = window.workspace.document;
    window.addSessionNote();
    await window.workspace.refresh();
  });
  const note = () => page.evaluate(() => {
    const r = window.workspace;
    return [r.document === window.beforeNote, r.selectedProjectId, r.selectedTarget];
  });
  await button('撤销').focus();
  await page.keyboard.press('Control+z');
  await button('重做').and(page.locator(':enabled')).waitFor();
  assert.deepEqual(await note(), [true, 3, 4]);
  await button('重做').click();
  await button('撤销').and(page.locator(':enabled')).waitFor();
  assert.deepEqual(await note(), [true, 3, 4]);
  await checkMountedPeers(page);
  assert.deepEqual(errors, []);
  await page.close();
  await environmentControls(browser, url);
  console.log('Workspace dialogs passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });

async function checkMountedPeers(page) {
  await page.evaluate(async () => {
    window.mountPeers();
    await window.workspace.refresh();
    await window.workspace.selectProject(1);
  });
  const active = () => page.evaluate(() => {
    const r = window.workspace;
    return [r.selectedAddress, r.solve?.project ?? null];
  });
  const solve = async () => {
    await page.evaluate(() => window.workspace.selectScope({project:window.workspace.selectedProjectId,target:17}));
    await page.waitForFunction(() => !window.workspace.isSolvingCurrent);
  };
  const select = id => page.evaluate(id => window.workspace.selectProject(id), id);
  await solve();
  assert.deepEqual(await active(), [{project:1,target:17}, 1]);
  await select(1);
  assert.deepEqual(await active(), [{project:1,target:17}, 1], 'active project click preserves the selected universe');
  await select(3);
  assert.deepEqual(await active(), [{project:3,target:4}, null], 'project switch cannot inherit a sibling result');
  await solve();
  assert.deepEqual(await active(), [{project:3,target:17}, 3]);
  await select(1);
  await solve();
  assert.deepEqual(await active(), [{project:1,target:17}, 1], 'restore the matching project cache');
  const showPeer = open => page.evaluate(async open => {
    window.showPeer(open);
    await window.workspace.refresh();
  }, open);
  await showPeer(false);
  assert.deepEqual(await active(), [{project:3,target:4}, null], 'external close also selects the first local factory');
  await showPeer(true);
  await select(1);
  await page.evaluate(() => window.workspace.selectScope({project:window.workspace.selectedProjectId,target:18}));
  await showPeer(false);
  assert.deepEqual(await active(), [{project:3,target:4}, null], 'ordinary factory IDs are project-local too');
}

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
    const doc = window.__layoutDocument, project = doc.projects[0], factory = project.scopes[0];
    project.scopes.push({ ...structuredClone(factory), id: 3, name: '另一个工厂' });
    project.scopes.push({ id: 12, discover_sites:true, settings:{planet:null,surface:null}, name: '外星工厂', mechanics: [], targets: [], external_inputs: [],
      target_expressions: [], strict_source: true, strict_sink: true });
    const probe = window.probe = { revision: 1, game: 5, requests: [], solves: [], nextId: 20 };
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
      if (command === 'solve_scope') {
        probe.solves.push(args.target);
        if (args.target === factory.id || args.target === 3) return invoke(command, args);
        if (probe.solveFails) throw { code: 'no-solution', message: '旧工厂不可解' };
        return {session:'browser',scope:args.target,
          project: 1, revision: probe.revision, report: { context_generation: probe.game },
          status: {status: 'solved', cost: 0, mechanics: [], flows: [] },
        };
      }
      const action = args?.message?.action?.action;
      if (command !== 'dispatch' || !action || action.solve) return invoke(command, args);
      probe.requests.push(structuredClone(args));
      const { project: id, target } = args.message.action, { expected } = args;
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
      if (args.message.scope === 'project') {
        const [key, options] = Object.entries(action)[0];
        const copy = key === 'clone-scope';
        if (!copy && key !== 'add-factory') throw Error('Unexpected project edit: ' + key);
        const source = copy ? window.__layoutEdits.findScope(project, options.target) : {
          settings:{planet:null,surface:null}, discover_sites:false, mechanics:[], targets:[],
          external_inputs:[], target_expressions:[], strict_source:true, strict_sink:false,
        };
        if (!source) throw Error('Unknown source: ' + options.target);
        const target = probe.nextId++;
        project.scopes.push({ ...structuredClone(source), id:target, name: options.name ?? '副本' + target });
        const result = { revision: ++probe.revision, changed: true, created: { scopes: [target] },
          commands: [], history: window.__layoutEdits.history };
        // Exercise the real result subscriptions before the dialog can
        // select the copy. Rust tests cover which edit schedules the job.
        if (copy && !probe.delay) {
          const receipt = {project:1, revision:probe.revision};
          if (probe.failCopy) await window.__publishSolveError({
            ...receipt, target, context_generation:probe.game,
            diagnostic:{code:'no-solution', message:'副本无可行解',no_provider:[],no_consumer:[],flows:[]},
          });
          else await window.__publishSolve({
            ...receipt, scope:target, report:{context_generation:probe.game},
            status:{status:'solved', cost:42, mechanics:[], flows:[]},
          });
        }
        if (probe.delay) {
          probe.delay = false;
          await new Promise(resolve => {
            probe.finish = change => {
              delete probe.finish;
              if (change === 'undo') {
                project.scopes.pop();
                ++probe.revision;
              } else if (change === 'newer') {
                // A concurrent write while the host runs command effects can
                // replace the receipt's revision with the current stack head.
                project.name += '!';
                result.revision = ++probe.revision;
              }
              resolve();
            };
          });
        }
        return result;
      }
      const row = window.__layoutEdits.findScope(project, target);
      if (action.context) {
        Object.assign(row.settings, Object.values(action.context)[0]);
      } else {
        if ('set-strict-source' in action) row.strict_source = action['set-strict-source'].strict;
        else if ('set-strict-sink' in action) row.strict_sink = action['set-strict-sink'].strict;
        else if ('set-discover-sites' in action) row.discover_sites = action['set-discover-sites'];
        else throw Error('Unexpected environment edit: ' + JSON.stringify(action));
      }
      return { revision: ++probe.revision, changed: true, created: {}, commands: [],
        history: window.__layoutEdits.history };
    };
  });
  await page.goto(url);
  const panel = page.locator('details.panel').filter({ hasText: '环境与约束' });
  if (!await panel.evaluate(p => p.open)) await panel.locator('summary').click();
  await page.evaluate(async () => {
    window.probe.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  const done = () => page.waitForFunction(() => !window.probe.runtime.busy);
  const select = id => page.evaluate(id => window.probe.runtime.selectScope({project:1,target:id}), id);
  const requests = () => page.evaluate(() => window.probe.requests);
  const open = name => panel.getByRole('button', { name }).click();
  const pick = async name => {
    await page.locator('.sg-items > button[aria-label="' + name + '"]').click();
    await done();
  };
  const initialPlanet = await page.evaluate(() => window.probe.runtime.selectedScope.settings.planet);
  await open(/^星球：/);
  await select(3);
  await pick('gleba');
  await open(/^地表：/);
  await select(2);
  await select(3);
  await pick('orbit');
  await select(2);
  await open(/^地表：/);
  await page.evaluate(() => window.probe.runtime.selectScope({project:1,target:12}));
  await pick('orbit');
  assert.deepEqual(await requests(), [], 'switching factories and returning does not renew an old picker');

  await select(2);
  if (!await panel.evaluate(p => p.open)) await panel.locator('summary').click();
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
    assert.equal(await page.evaluate(() => window.probe.runtime.selectedScope.settings.planet), initialPlanet);
  }
  for (const [label, key, name] of [['星球', 'planet', 'gleba'], ['地表', 'surface', 'orbit']]) {
    await open(new RegExp('^' + label + '：'));
    await pick(name);
    const current = () => page.evaluate(key => window.probe.runtime.selectedScope.settings[key], key);
    assert.equal(await current(), name);
    await panel.getByTitle('清除' + label).click();
    await done();
    assert.equal(await current(), null);
  }

  const checkboxes = panel.getByRole('checkbox', {name:/严格/});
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
  for (const target of [2, 12]) {
    if (target === 12) {
      await page.evaluate(() => window.probe.runtime.selectScope({project:1,target:12}));
      if (!await panel.evaluate(p => p.open)) await panel.locator('summary').click();
    }
    const discovery = panel.getByRole('checkbox', {name:/可探索/});
    const initial = await discovery.isChecked();
    await discovery.click();
    await done();
    assert.equal(await discovery.isChecked(), !initial);
    assert.deepEqual((await requests()).at(-1).message.action, {project:1, target, action:{'set-discover-sites':!initial}});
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
  await delayedCreations(page);
  // The compact picker uses the same IDs as the tab strip.
  await page.setViewportSize({width:780, height:900});
  const picker = page.getByRole('combobox', {name:'切换工厂'});
  await picker.selectOption({label:'外星工厂'});
  assert.deepEqual(await page.evaluate(() => window.probe.runtime.selectedTarget), 12);
  await picker.selectOption({index:0});
  assert.deepEqual(await page.evaluate(() => window.probe.runtime.selectedTarget), 2);
  assert.deepEqual(errors, []);
  await page.close();
}

async function delayedCreations(page) {
  const button = name => page.getByRole('button', { name, exact: true });
  const selection = () => page.evaluate(() => window.probe.runtime.selectedTarget);

  // A real context menu on a sibling tab may clone a non-active factory.
  await page.evaluate(() => {
    window.probe.delay = true;
    return window.probe.runtime.selectScope({project:1,target:2});
  });
  await button('外星工厂').click({ button: 'right' });
  await button('克隆工厂').click();
  await page.waitForFunction(() => !!window.probe.finish);
  await page.evaluate(() => window.probe.finish('undo'));
  await page.waitForFunction(() => !window.probe.runtime.busy);
  assert.deepEqual(await selection(), 2, 'never switch to a vanished clone');
  assert.equal(await page.evaluate(() => window.probe.solves.includes(20)), false, 'no ghost solve');

  for (const [kind, stale, wanted] of [
    ['copy-local', 'switch', 12],
    ['copy-universe', 'aba', 2],
    ['add-factory', 'switch', 12],
    ['add-factory', 'newer', 2],
  ]) {
    const committed = await page.evaluate(async ({ kind, stale }) => {
      const probe = window.probe, r = probe.runtime;
      await r.selectScope({project:1,target:2});
      probe.delay = true;
      const op = kind === 'add-factory' ? r.addFactory('新工厂')
        : r.cloneScope({ project: 1, target: kind === 'copy-universe' ? 12 : 2 });
      if (stale !== 'newer') await r.selectScope({project:1,target:12});
      if (stale === 'aba') await r.selectScope({project:1,target:2});
      probe.finish(stale);
      await op;
      const target = probe.nextId - 1;
      return !!window.__layoutEdits.findScope(r.selectedProject, target);
    }, { kind, stale });
    assert.equal(committed, true, kind + ' still publishes the document');
    assert.deepEqual(await selection(), wanted, kind + ' preserves the current selection');
  }

  const fresh = await page.evaluate(async () => {
    const p = window.probe, r = p.runtime;
    await r.cloneScope({ project: 1, target: 3 });
    const factory = [r.selectedTarget, r.solve?.status.cost];
    await r.addFactory('空工厂');
    const empty = r.selectedTarget;
    p.failCopy = true;
    await r.cloneScope({ project: 1, target: 12 });
    const universe = [r.selectedTarget, r.solve, r.solveError];
    return {factory, empty, universe, duplicate:p.solves.filter(id=>id>=25)};
  });
  assert.deepEqual(fresh, {factory:[25,42], empty:26, universe:[27,null,'副本无可行解'], duplicate:[]},
    'the new tab retains early host answers and does not request a second solve');
  // An empty table must not inherit a previous scope's error.
  await page.evaluate(async () => {
    const p = window.probe;
    p.solveFails = true;
    await p.runtime.recompute().then(() => { throw Error("expected a rejected solve"); }, () => {});
  });
  assert.equal(await page.evaluate(() => window.probe.runtime.solveError), '旧工厂不可解');
  const empty = await page.evaluate(async () => {
    const p = window.probe, r = p.runtime;
    p.solveFails = false;
    await r.addFactory('新的空工厂');
    return [r.selectedTarget, r.solve, r.solveError, r.solveDiagnostic,
      r.isSolvingCurrent, p.solves.includes(r.selectedTarget)];
  });
  assert.deepEqual(empty, [28, null, null, null, false, false]);
  await page.evaluate(() => window.probe.runtime.selectScope({project:1, target:25}));
  assert.deepEqual(await selection(), 25, 'an existing factory stays selectable after creating more factories');
}
