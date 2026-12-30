// Replay actual runtime guards and replies. Set METATORIO_DOCUMENT_REPLAY to
// the built example executable to run without Cargo.
const {execFileSync} = require('node:child_process');
const path = require('node:path');
const assert = require('node:assert/strict');
const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');

function replay() {
  const program = process.env.METATORIO_DOCUMENT_REPLAY;
  const args = program ? [] : ['run', '--quiet', '--locked', '-p', 'metatorio-native',
    '--no-default-features', '--features', 'workspace,highs', '--example', 'document_replay', '--'];
  return JSON.parse(execFileSync(program || 'cargo', [...args, 'planning-actions'], {
    cwd: path.resolve(__dirname, '../..'), encoding:'utf8', windowsHide:true, stdio:['ignore','pipe','inherit'],
  }));
}

withBrowser({port: Number(process.env.UI_TEST_PORT || 5225)}, async (browser, url) => {
  const {initial, accepted, conflict, independent, retry} = replay();
  const [project, peer] = initial.update.document.projects;
  const page = await browser.newPage({viewport:{width:1500,height:910}});
  const errors = [], writes = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, project.factories[0].mechanics.length);
  await page.exposeFunction('holdPlanningEdit', request => new Promise(resolve => {
    writes.push({request:JSON.parse(request), resolve});
  }));
  await page.addInitScript(frame => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    window.__catalogSource = () => ({session:frame.session});
    window.__layoutDocument.projects = frame.update.document.projects;
    api.invoke = async (command, args) => {
      // Suppress the unrelated solved event from the layout fixture.
      if (command === 'plugin:event|listen' && args.event === 'solve-result') return args.handler;
      if (command === 'sync_document') {
        return {...window.__catalogFrame(), project_paths:[], ...structuredClone(frame)};
      }
      if (command !== 'dispatch') return invoke(command, args);
      const step = await window.holdPlanningEdit(JSON.stringify(args));
      frame = step.frame;
      window.__layoutDocument.projects = frame.update.document.projects;
      if ('Err' in step.result) throw step.result.Err;
      return step.result.Ok;
    };
  }, initial);
  await page.goto(url);
  await page.getByRole('button', {name:'规划偏好', exact:true}).click();
  await page.evaluate(async () => {
    window.planningRuntime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  const prefs = page.locator('.prefs-modal');
  async function choose(quality) {
    await prefs.getByRole('button', {name:'+ 添加插件塔', exact:true}).click();
    const picker = page.getByRole('dialog', {name:'添加枚举插件塔'});
    await picker.locator('.q-chip[aria-label="' + quality + '"]').click();
    await picker.getByRole('button', {name:'插件塔', exact:true}).click();
    await picker.waitFor({state:'detached'});
  }
  async function release(index, step) {
    await waitFor(() => writes.length > index);
    assert.deepEqual(writes[index].request, step.request, 'full IPC message and original guard');
    writes[index].resolve(step);
  }
  const snapshot = () => page.evaluate(() => {
    const r = window.planningRuntime;
    return {
      selected:r.selectedProjectId, revision:r.captureEdit(r.selectedProjectId).revision,
      busy:r.busy, diagnostic:r.lastDiagnostic?.code ?? null, canUndo:r.history.can_undo,
      unsaved:r.document.projects.filter(p => r.projectUnsaved(p.id)).map(p => p.id),
      plans:r.document.projects.map(p => p.planning.enumerate_beacons.map(plan =>
        plan.module_config.beacons.map(tower => tower.beacon.quality))),
    };
  });

  // Both pickers saw the same project publication. The second click commits first.
  await choose('稀有');
  await choose('传说');
  await release(1, accepted);
  await prefs.locator('.prefs-item.column').waitFor();
  assert.equal((await snapshot()).busy, true);
  assert.equal(conflict.result.Err.code, 'stale-edit');
  assert.equal(conflict.frame.revision, accepted.result.Ok.revision);
  await release(0, conflict);
  await waitFor(async () => !(await snapshot()).busy);
  assert.deepEqual(await snapshot(), {
    selected:project.id, revision:accepted.result.Ok.revision, busy:false,
    diagnostic:'stale-edit', canUndo:true, unsaved:[project.id], plans:[[['legendary']], []],
  });
  assert.equal(writes.length, 2, 'a conflict must not silently retry');

  // Retry explicitly against the refreshed project. Another project can
  // commit first without invalidating the original destination.
  await choose('稀有');
  await waitFor(() => writes.length === 3);
  await page.evaluate(async id => {
    const r = window.planningRuntime;
    await r.selectProject(id);
    window.peerEdit = r.addEnumeratedBeacon({id:'beacon',quality:'normal'});
  }, peer.id);
  await release(3, independent);
  await page.evaluate(() => window.peerEdit);
  assert.deepEqual(await snapshot(), {
    selected:peer.id, revision:independent.result.Ok.revision, busy:true,
    diagnostic:null, canUndo:true, unsaved:[project.id,peer.id], plans:[[['legendary']], [['normal']]],
  });
  await release(2, retry);
  await waitFor(async () => !(await snapshot()).busy);
  assert.deepEqual(await snapshot(), {
    selected:peer.id, revision:retry.result.Ok.revision, busy:false,
    diagnostic:null, canUndo:true, unsaved:[project.id,peer.id], plans:[[['legendary'], ['rare']], [['normal']]],
  });
  assert.equal(writes.length, 4, 'one atomic dispatch per selection');
  assert.deepEqual(errors, []);
  console.log('Beacon plans passed: stale guard, explicit retry and independent project edits.');
}).catch(error => {console.error(error); process.exitCode = 1;});
