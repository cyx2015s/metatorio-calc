// Browser-only IPC regression. The same published rows can belong to a new
// solve generation after undo, or to new prototypes under the same context ID.
const assert = require('node:assert/strict');
const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');

withBrowser({port:Number(process.env.UI_TEST_PORT || 5257)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1480, height:930}});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await seed(page, 1);
  await page.addInitScript(() => {
    const {projects} = window.__layoutDocument;
    const first = projects[0];
    first.factories.push({...structuredClone(first.factories[0]), id:3, name:'另一座工厂'});
    projects.push({...structuredClone(first), id:4, name:'另一份工程'});
    const state = window.blueprint = {revision:0, generation:0, sibling:0, game:0, requests:[], copied:[]};
    Object.defineProperty(navigator, 'clipboard', {
      configurable:true, value:{writeText:async text => state.copied.push(text)},
    });
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === 'sync_document') return {
        ...await invoke(cmd, args), revision:state.revision,
        context_generations:state.game ? projects.map(p => [p.id, state.game]) : [],
        solve_generations:{factories:projects.flatMap(p => p.factories.map(f =>
          [p.id, f.id, f.id === 2 ? state.generation : state.sibling])), universes:[]},
      };
      if (cmd === 'game_capabilities') {
        const games = await invoke(cmd, args);
        const capability = games[0].capabilities.find(c => c.id === 'blueprint');
        capability.providers = [{id:'test.storage', label:'库存区', description:'Storage'}];
        capability.default_provider = location.search.includes('explicit') ? null : 'test.storage';
        return games;
      }
      if (cmd === 'get_blueprint_logistics_catalog') {
        if (state.hold === 'catalog') {
          state.hold = null;
          await new Promise(resolve => state.release = resolve);
          throw Error('旧目录错误');
        }
        return {
          // No belt family, arm or pole is needed to place a passive bank.
          belts:[], default_belt_name:null,
          poles:[], default_pole_name:'pole',
          inserters:[], default_inserter_name:'arm',
          undergrounds:[], splitters:[], roboports:[], qualities:[], max_achievable_belt_stack_size:1,
        };
      }
      if (cmd === 'generate_factory_blueprint') {
        state.planner = args.options?.planner;
        const number = state.requests.push([args.project, args.factory, state.generation, state.game]);
        if (state.hold === 'layout') {
          state.hold = null;
          await new Promise(resolve => state.release = resolve);
        }
        return {
          planner: {id:'test.storage', label:'库存区'},
          boundary:{factory:args.factory, onsite:[5], offsite:[], allocated:[], fuel_assignments:[], flows:[]},
          effects:{recipes:[], changes:[], unverified:[]},
          offsite:[], circuits:[],
          installations:[{mechanic:5,kind:'spoil',amount:20,ports:[],devices:[
            {entity:{id:'steel-chest',quality:'normal'},equivalents:0.01,placements:[1]},
          ]}],
          blueprint_string:'layout-' + number, ports:{target_outputs:[]}, verification_passed:true,
          production_bounds:{min_x:0, min_y:0, max_x:1, max_y:1, width:2, height:2, area:4},
          production_entities:1, machine_area:1, connections:[], glyphs:[], effective_options:{},
          warnings:[], cold_start_loops:[],
        };
      }
      return invoke(cmd, args);
    };
  });
  await page.goto(url);
  const dialog = page.getByRole('dialog', {name:'Factorio 2.1 工厂蓝图'});
  const ready = dialog.getByText('静态校验通过', {exact:true});
  const width = dialog.getByLabel('最大宽度');
  const copy = dialog.getByRole('button', {name:'复制蓝图字符串', exact:true});
  async function refresh(changes) {
    await page.evaluate(async changes => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      Object.assign(window.blueprint, changes);
      await runtime.refresh();
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    }, changes);
  }
  async function release() {
    await page.evaluate(async () => {
      window.blueprint.release();
      delete window.blueprint.release;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
  }

  await page.getByRole('button', {name:'生成蓝图…', exact:true}).click();
  await ready.waitFor();
  const selector = dialog.locator('select').filter({has:page.locator('option[value="test.storage"]')});
  assert.equal((await selector.locator('option:checked').innerText()).trim(), '默认 · 库存区');
  await width.fill('21');
  await page.evaluate(() => window.__layoutDocument.projects[0].factories[1].strict_sink = false);
  await refresh({revision:1, sibling:1, hold:'layout'});
  assert.equal(await width.inputValue(), '21');
  assert.equal(await page.evaluate(() => window.blueprint.requests.length), 1, 'sibling changed');
  await dialog.getByRole('button', {name:'重新生成', exact:true}).click();
  await waitFor(() => page.evaluate(() => !!window.blueprint.release));

  // The bytes, targets and objective are unchanged after two skipped edits.
  await refresh({revision:3, generation:3});
  await ready.waitFor();
  assert.equal(await width.inputValue(), '');
  await release();
  await copy.click();
  assert.deepEqual(await page.evaluate(() => window.blueprint.copied), ['layout-3']);

  await refresh({game:1, hold:'catalog'});
  await waitFor(() => page.evaluate(() => !!window.blueprint.release));
  assert.equal(await copy.isDisabled(), true);
  assert.equal(await dialog.locator('canvas').count(), 0);
  await refresh({game:2});
  await ready.waitFor();
  await release();
  assert.equal(await dialog.getByRole('alert').count(), 0);
  await copy.click();
  assert.equal(await page.evaluate(() => window.blueprint.copied.at(-1)), 'layout-4');

  await page.evaluate(async () => (await import('/src/lib/runtime/store.svelte.ts')).runtime.selectProject(4));
  await ready.waitFor();
  await page.evaluate(async () => (await import('/src/lib/runtime/store.svelte.ts')).runtime.selectFactory(3));
  await ready.waitFor();
  assert.deepEqual(await page.evaluate(() => window.blueprint.requests),
    [[1,2,0,0],[1,2,0,0],[1,2,3,0],[1,2,3,2],[4,2,3,2],[4,3,3,2]]);
  await width.fill('22');
  await page.evaluate(() => window.__layoutDocument.projects[1].factories[1].name = '新蓝图名称');
  await refresh({revision:4});
  await ready.waitFor();
  assert.equal(await width.inputValue(), '22', 'a label change keeps layout options');
  assert.equal(await page.evaluate(() => window.blueprint.requests.length), 7);
  await page.evaluate(() => window.__layoutDocument.projects.length = 0);
  await refresh({revision:5});
  await dialog.waitFor({state:'detached'});
  await page.goto(url + '?explicit');
  await page.getByRole('button', {name:'生成蓝图…', exact:true}).click();
  await dialog.getByText('请先选择蓝图规划器。').waitFor();
  const start = dialog.getByRole('button', {name:'生成蓝图',exact:true});
  assert.equal(await start.isDisabled(), true);
  assert.equal(await page.evaluate(() => window.blueprint.requests.length), 0);
  await selector.selectOption('test.storage');
  await start.click();
  await ready.waitFor();
  assert.equal(await page.evaluate(() => window.blueprint.planner), 'test.storage');
  assert.deepEqual(errors, []);
  console.log('Blueprint generation browser passed.');
}).catch(error => { console.error(error); process.exitCode = 1; });
