// Same file contents do not imply the same game, solve generation or draft owner.
const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({port:Number(process.env.UI_TEST_PORT || 5252)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1480,height:930}});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await seed(page, 1);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0], factory = project.factories[0];
    factory.budgets = [{metric:'power', min:null, max:10, penalty:null}];
    project.factories.push({...structuredClone(factory), id:3, name:'另一座工厂'});
    const state = window.originTest = {game:1, rev:1, generation:1, jobs:[], tickets:[], cancelled:[], edits:[], applied:[]};
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__catalogSource = () => ({session:'analysis', installation:state.game});
    const reply = {revision:1, changed:true, created:{}, commands:[], history:{can_undo:true, can_redo:false}};
    window.__TAURI_INTERNALS__.invoke = async (cmd, args = {}) => {
      if (cmd === 'sync_document') return {
        ...await invoke(cmd, args), session:'analysis', revision:state.rev, context_generations:[[1,state.game]],
        inspection_catalog:[{field:'demo.inspection@1', label:'显示分类', default_json:'true',editor:'toggle'}],
        solve_generations:[[1,{factory:2},state.generation],[1,{factory:3},state.rev],
          ...(project.universes ?? []).map(u => [project.id, {universe:u.id}, state.generation])],
      };
      if (cmd === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{project:1, universe:7, revision:state.rev, report:{context_generation:state.game},
        status:{status:'solved', cost:0, mechanics:[], flows:[]}}};
      if (cmd === 'cancel_analysis') { state.cancelled.push(args.runId); return; }
      if (cmd === 'analyze_factory') {
        const variables = state.jobs.push(args.runId);
        const ticket = crypto.randomUUID();
        state.tickets.push(ticket);
        const revision = state.reportRevision ?? state.rev;
        if (state.hold) {
          state.hold = false;
          await new Promise(resolve => state.resume = resolve);
        }
        const point = {cost:2, exchange:null, mechanics:[], supplies:[], binding:[], limits:[]};
        return {frontier_ticket:ticket, report:{revision, variables, solver:'highs', constraints:2, strict_source:true, strict_sink:false,
          result:{frontier:{budget:48, tolerance:1e-6, solves:5, pending:0,
            points:[{...point,x:1,y:3}, {...point,x:2,y:2}]}}}};
      }
      if (cmd === 'dispatch' && args.message.action.action?.['set-budgets']) {
        state.edits.push(structuredClone(args));
        if (args.expected?.revision < state.minimumEdit) {
          throw {code:'stale-edit', message:'编辑对象或依赖已更改，请核对最新内容后重试'};
        }
        if (args.message.scope !== 'edit') throw Error('expected a scoped budget edit');
        const owner = args.message.action.target;
        const target = owner.universe != null ? project.universes.find(u => u.id === owner.universe)
          : project.factories.find(f => f.id === owner.factory);
        target.budgets = structuredClone(args.message.action.action['set-budgets'].budgets);
        state.generation = ++state.rev;
        return {...reply, revision:state.rev};
      }
      if (cmd === 'apply_frontier') {
        state.applied.push(structuredClone(args));
        await new Promise(resolve => state.release = resolve);
        return {...reply, revision:state.rev};
      }
      return invoke(cmd, args);
    };
  });
  await page.goto(url);
  const dialog = page.getByRole('dialog',{name:'工厂优化分析'});
  const button = name => dialog.getByRole('button',{name,exact:true});
  const plot = dialog.locator('.plot'), max = dialog.getByLabel('上限',{exact:true});
  const start = button('开始分析'), save = button('仅保存预算并重算');
  async function open() {
    await page.getByRole('button',{name:/^帕累托前沿/}).click();
    await plot.waitFor();
    await dialog.locator('.settings > summary').click();
  }
  async function refresh(changes) {
    await page.evaluate(async changes => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      Object.assign(window.originTest, changes);
      await runtime.refresh();
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    }, changes);
  }

  await open();
  await refresh({game:2});
  assert.equal(await plot.count(), 0, 'same game ID and same revision can contain new prototypes');
  await dialog.getByText(/游戏数据已更换/).waitFor();
  await max.fill('8');
  await page.evaluate(() => window.originTest.hold = true);
  await start.click();
  await waitFor(() => page.evaluate(() => !!window.originTest.resume));
  await refresh({game:3});
  assert.equal(await max.inputValue(), '10', 'a game replacement cannot inherit a draft');
  assert.ok(await page.evaluate(() => window.originTest.cancelled.includes(window.originTest.jobs[1])));
  await start.click();
  await plot.waitFor();
  await page.evaluate(() => window.originTest.resume());
  await refresh({});
  assert.match(await dialog.locator('.meta').innerText(), /3 变量/, 'late analysis cannot replace a newer preview');

  // An unrelated sibling changes the global revision only. Keep the draft and its original guard.
  await max.fill('8');
  await page.evaluate(() => window.__layoutDocument.projects[0].factories[1].targets[0].amount++);
  await refresh({rev:2});
  assert.equal(await max.inputValue(), '8');
  await save.click();
  await dialog.waitFor({state:'detached'});
  const edit = await page.evaluate(() => window.originTest.edits[0]);
  assert.deepEqual(edit.expected, {session:'analysis', project:1, revision:1, context_generation:3});
  assert.equal(edit.message.scope, 'edit');
  assert.deepEqual(edit.message.action.target, {factory: 2});
  assert.equal(edit.message.action.action['set-budgets'].expected[0].max, 10);

  await open();
  await refresh({rev:5, generation:5});
  assert.equal(await plot.count(), 0, 'a change followed by undo can restore identical bytes');
  await page.evaluate(() => window.originTest.reportRevision = 3);
  await start.click();
  await dialog.getByText(/分析结果已过期/).waitFor();
  assert.equal(await plot.count(), 0);
  await page.evaluate(() => delete window.originTest.reportRevision);
  await max.fill('6');
  await dialog.getByLabel('机制范围').selectOption('all');
  await start.click();
  await plot.waitFor();
  await page.evaluate(() => window.__layoutDocument.projects[0].planning.preserve_existing_mechanics = true);
  await refresh({rev:6});
  assert.equal(await plot.count(), 0, 'candidate preferences can change without a solve generation change');
  assert.equal(await max.inputValue(), '6');
  assert.ok(await save.isDisabled());
  await button('沿用预算草稿').click();
  await start.click();
  await plot.waitFor();
  await button('应用此折点…').click();
  await button('确认应用并重算').click();
  await waitFor(() => page.evaluate(() => !!window.originTest.release));
  assert.ok(await dialog.locator('.dot').nth(1).isDisabled(), 'displayed choice stays fixed while applying');
  assert.ok(await dialog.locator('button.columns').nth(1).isDisabled());
  await page.evaluate(() => window.originTest.release());
  await dialog.waitFor({state:'detached'});
  const applied = await page.evaluate(() => {
    const {jobs, tickets, applied} = window.originTest;
    return {choice:applied[0], id:jobs.at(-1), ticket:tickets.at(-1)};
  });
  assert.equal(applied.choice.index, 0);
  assert.equal(applied.choice.runId, applied.id);
  assert.equal(applied.choice.frontierTicket, applied.ticket);

  // Renaming the project changes its edit generation without changing the
  // visible budget, solve generation, settings, planning or factory.
  await open();
  await max.fill('7');
  await page.evaluate(() => window.__layoutDocument.projects[0].name = '重命名');
  await refresh({rev:7, minimumEdit:7});
  await save.click();
  await dialog.getByText(/编辑对象或依赖已更改/).waitFor();
  assert.equal(await max.inputValue(), '7');
  assert.ok(await save.isDisabled(), 'a rejected guard must not be retried indefinitely');
  await button('沿用预算草稿').click();
  await save.click();
  await dialog.waitFor({state:'detached'});
  const attempts = await page.evaluate(() => window.originTest.edits.slice(-2));
  assert.deepEqual(attempts.map(x => x.expected.revision), [6, 7]);
  assert.ok(attempts.every(x => x.message.action.action['set-budgets'].budgets[0].max === 7));

  // The universe editor also uses the initial project guard and its own baseline.
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    const p = window.__layoutDocument.projects[0];
    const location = {kind:'planet', name:'nauvis'};
    p.universes = [{id:7, name:'跨星球工厂', targets:[], target_expressions:[], external_inputs:[],
      strict_source:true, strict_sink:false, budgets:[{metric:'power', min:null, max:15, penalty:null}],
      mechanics:[{id:101, enabled:true, location, mechanic:p.factories[0].mechanics[0].mechanic}]}];
    await runtime.refresh();
    await runtime.selectUniverse(7);
  });
  await open();
  await max.fill('13');
  await save.click();
  await dialog.waitFor({state:'detached'});
  const universeEdit = await page.evaluate(() => window.originTest.edits.at(-1));
  assert.equal(universeEdit.message.scope, 'edit');
  assert.deepEqual(universeEdit.message.action.target, {universe: 7});
  assert.equal(universeEdit.message.action.action['set-budgets'].expected[0].max, 15);
  assert.deepEqual(universeEdit.expected, {session:'analysis', project:1, revision:8, context_generation:3});
  assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].factories[0].budgets[0].max), 7);
  // Display controls may change independently of the plan generation.
  // An inherited edit must retire the frontier, but pinning the same value,
  // a masked project edit and an unknown field should keep the new report.
  await open();
  const display = async (local, project, revision) => {
    await page.evaluate(({local, project}) => {
      const p = window.__layoutDocument.projects[0];
      p.inspection_settings = project;
      p.universes[0].inspection_settings = local;
    }, {local, project});
    await refresh({rev:revision});
  };
  const off = {'demo.inspection@1':'false'};
  await display(undefined, off, 10);
  assert.equal(await plot.count(), 0, 'project inspection settings changed');
  await start.click();
  await plot.waitFor();
  await display(off, off, 11);
  await display({...off, 'demo.inspection@2':'null'}, {}, 12);
  assert.equal(await plot.count(), 1, 'effective inspection settings unchanged');
  await display(undefined, {}, 13);
  assert.equal(await plot.count(), 0, 'inheritance changed the effective value');
  await page.evaluate(() => { delete window.originTest.resume; window.originTest.hold = true; });
  await start.click();
  await waitFor(() => page.evaluate(() => !!window.originTest.resume));
  await display(undefined, off, 14);
  await page.evaluate(() => window.originTest.resume());
  await refresh({});
  assert.ok(await page.evaluate(() => window.originTest.cancelled.includes(window.originTest.jobs.at(-1))));
  assert.equal(await plot.count(), 0, 'do not publish late observations after undo');
  // Once confirmed, the handle belongs to the numeric commit. A concurrent
  // presentation change must not cancel it or hide the submitted selection.
  await page.evaluate(() => delete window.originTest.release);
  await dialog.getByLabel('机制范围').selectOption('all');
  await start.click();
  await plot.waitFor();
  await button('应用此折点…').click();
  await button('确认应用并重算').click();
  await waitFor(() => page.evaluate(() => !!window.originTest.release));
  await display(undefined, {}, 15);
  assert.equal(await page.evaluate(() => window.originTest.cancelled.includes(window.originTest.jobs.at(-1))), false);
  assert.ok(await dialog.locator('.dot').first().isDisabled());
  await page.evaluate(() => window.originTest.release());
  await dialog.waitFor({state:'detached'});
  assert.deepEqual(errors, []);
  console.log('Analysis generations passed: contexts, overlapping requests, guard, ABA, candidate drafts and apply.');
}).catch(error => {console.error(error); process.exitCode = 1;});
