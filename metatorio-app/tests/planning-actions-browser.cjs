// Hold requests before the real editor sees them. The session decides which
// edits are stale, publishes the history and owns the save points.
const assert = require('node:assert/strict');
const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {editSession} = require('./edit-session.cjs');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5225)}, async (browser, url) => {
  const [project, peer] = [1,50].map(id => ({
    id, name:'项目'+id, settings:{quality_limit:'legendary',all_accessible:true},
    factories:[{id:id+1}],
  }));
  const page = await browser.newPage({viewport:{width:1500,height:910}});
  const errors = [], writes = [];
  page.on('pageerror', error => errors.push(String(error)));
  await editSession(page, [project, peer]);
  await page.exposeFunction('holdPlanningEdit', () => new Promise(resolve => writes.push(resolve)));
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    api.invoke = async (command, args) => {
      if (command === 'dispatch') await window.holdPlanningEdit();
      return invoke(command,args);
    };
  });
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
  async function release(index) {
    await waitFor(() => writes.length > index);
    writes[index]();
  }
  const snapshot = () => page.evaluate(async () => {
    const r = window.planningRuntime;
    const {gameTabs} = await import('/src/lib/documents/session.svelte.ts');
    return {
      selected:r.selectedProjectId,
      busy:r.busy, diagnostic:r.lastDiagnostic?.code ?? null, canUndo:r.activeHistory?.undo != null,
      unsaved:gameTabs('factorio').filter(t => t.modified).map(t => Number(t.id)),
      plans:r.document.projects.map(p => p.planning.enumerate_beacons.map(plan =>
        plan.module_config.beacons.map(tower => tower.beacon.quality))),
    };
  });

  // Both pickers saw the same project publication. The second click commits first.
  await choose('稀有');
  await choose('传说');
  await release(1);
  await prefs.locator('.prefs-item.column').waitFor();
  assert.equal((await snapshot()).busy, true);
  await release(0);
  await waitFor(async () => !(await snapshot()).busy);
  assert.deepEqual(await snapshot(), {
    selected:project.id, busy:false,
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
  await release(3);
  await page.evaluate(() => window.peerEdit);
  assert.deepEqual(await snapshot(), {
    selected:peer.id, busy:true,
    diagnostic:null, canUndo:true, unsaved:[project.id,peer.id], plans:[[['legendary']], [['normal']]],
  });
  await release(2);
  await waitFor(async () => !(await snapshot()).busy);
  assert.deepEqual(await snapshot(), {
    selected:peer.id, busy:false,
    diagnostic:null, canUndo:true, unsaved:[project.id,peer.id], plans:[[['legendary'], ['rare']], [['normal']]],
  });
  assert.equal(writes.length, 4, 'one atomic dispatch per selection');
  assert.deepEqual(errors, []);
  console.log('Beacon plans passed: stale guard, explicit retry and independent project edits.');
}).catch(error => {console.error(error); process.exitCode = 1;});
