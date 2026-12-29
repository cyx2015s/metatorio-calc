const assert = require('node:assert/strict');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

// A replacement recommendation provider can repeat a prototype, preset or
// role. Its initial action is the payload, not an ID synthesized from the name.
withBrowser({ port:Number(process.env.UI_TEST_PORT || 5381) }, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1280,height:850}});
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await seed(page, 3);
  await page.addInitScript(() => {
    const factory = window.__layoutDocument.projects[0].factories[0];
    const q = (id, quality='normal') => ({id, quality});
    const engine = quality => ({type:'generator', generator:q('steam-engine', quality), fluid:'steam', temperature:165});
    factory.mechanics[1].mechanic = engine('normal');
    factory.mechanics[2].mechanic = {type:'item-fuel', item:q('coal')};
    const process = id => ({ provider:'field/test',revision:3,id });
    const machine = q('assembling-machine-2','rare');
    factory.mechanics.push({id:4,enabled:true,mechanic:{type:'process',machine,process:process('{"serial":9007199254740992}')}});
    const gen = (quality, role, note) => ({
      kind:'generator', name:'steam-engine', initial:{'set-machine':q('steam-engine', quality)}, role, note,
    });
    const items = [
      gen('normal','producer','基础方案'), gen('rare','producer','第一推荐'),
      gen('rare','producer','相同推荐'), gen('rare','consumer','另一角色'),
      ...['normal','rare'].flatMap(quality => [
        {kind:'recipe', name:'iron-plate', role:'producer', initial:{'set-recipe':q('iron-plate',quality)}},
        {kind:'item-fuel', name:'coal', role:'consumer', initial:{'set-item':q('coal',quality)}},
      ]),
      {kind:'recipe', name:'自选机型', role:'producer', initial:{'set-machine':q('assembling-machine-2')}},
      ...['{"serial":9007199254740992}', '{"serial":9007199254740993}', 'retired'].map(id => ({
        kind:'process',name:'field/test/'+id+'@3',role:'producer',initial:{'set-process':process(id)},
      })),
      ...[0, 2].map(count => ({kind:'reactor', name:'nuclear-reactor', role:'producer', initial:{'set-neighbours':count}})),
    ];
    let revision = 0;
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.picks = [];
    window.__TAURI_INTERNALS__.invoke = async (cmd,args) => {
      if (cmd === 'suggest') return structuredClone(items);
      if (cmd === 'dispatch' && args.message.action?.action?.['add-mechanic']) {
        const {message, expected} = JSON.parse(JSON.stringify(args));
        const add = message.action.action['add-mechanic'];
        window.picks.push({add, revision:expected?.revision});
        if (!revision) await new Promise(resolve => { window.finishPick = resolve; });
        const id = 100 + revision;
        const mechanic = add.kind === 'generator' ? engine(add.initial['set-machine'].quality)
          : add.kind === 'process' ? {type:'process',machine,process:add.initial['set-process']}
          : {type:'reactor', reactor:q(''), neighbours:add.initial['set-neighbours'], fuel:null};
        factory.mechanics.push({id, enabled:true, mechanic});
        return {revision:++revision, changed:true, created:{mechanics:[id]}, commands:[], history:{can_undo:true,can_redo:false}};
      }
      const result = await invoke(cmd,args);
      if (cmd === 'game_capabilities') {
        const recommend = result.find(g => g.id === 'factorio').capabilities.find(c => c.id === 'recommend');
        recommend.providers.push({id:'other', label:'Other', description:'Other recommendations'});
      }
      if (cmd === 'sync_document') {
        result.revision = revision;
        result.solve_generations = window.__scopeVersions(result.update.document, revision);
      }
      return result;
    };
  });
  await page.goto(url);
  await page.locator('.targets-panel .target-row .hover-icon').first().click({button:'right'});
  const modal = page.getByRole('dialog',{name:'供需建议'});
  const source = modal.getByLabel('推荐来源',{exact:true});
  const rows = modal.locator('.prefs-item');
  const row = hasText => rows.filter({hasText});
  const add = text => row(text).getByRole('button',{name:'添加',exact:true});
  const existing = text => row(text).getByText('已存在',{exact:true}).count();
  const search = modal.getByLabel('搜索建议');
  await search.waitFor();
  assert.equal(await rows.count(),14);
  assert.equal(await existing('循环抽取 · 湖面'),1);
  assert.equal(await existing('循环抽取 · 盐湖'),0);
  assert.ok(await add('生产方式不可用').isDisabled());
  for (const text of ['基础方案','物品品质 · 普通','配方品质 · 普通','自选机型']) assert.equal(await existing(text),1,text);
  for (const text of ['第一推荐','物品品质 · 稀有','配方品质 · 稀有','另一角色']) assert.equal(await existing(text),0,text);
  await search.fill('steam-engine');
  assert.equal(await rows.count(),4);
  assert.equal(await rows.getByText('设备品质 · 稀有',{exact:true}).count(),3);
  await add('第一推荐').click();
  await waitFor(() => page.evaluate(() => !!window.finishPick));
  assert.ok(await source.isDisabled(), 'do not replace the list while inserting a candidate');
  assert.equal(await modal.getByText('添加中…',{exact:true}).count(),1);
  assert.ok(await add('另一角色').isDisabled());
  await search.fill('coal');
  assert.equal(await rows.count(),2);
  await page.evaluate(() => window.finishPick());
  await search.fill('steam-engine');
  await row('第一推荐').getByText('✓ 已添加',{exact:true}).waitFor();
  assert.ok(await source.isEnabled());
  assert.ok(await add('相同推荐').isEnabled());
  assert.ok(await add('另一角色').isEnabled());
  assert.equal(await existing('另一角色'),1);
  await search.fill('nuclear-reactor');
  assert.equal(await rows.count(),2);
  await add('"set-neighbours":0').click();
  await row('"set-neighbours":0').getByText('✓ 已添加',{exact:true}).waitFor();
  assert.ok(await add('"set-neighbours":2').isEnabled());
  await search.fill('盐湖');
  assert.equal(await rows.count(),1);
  assert.doesNotMatch(await rows.textContent(),/9007199254740993/);
  await add('循环抽取 · 盐湖').click();
  await row('循环抽取 · 盐湖').getByText('✓ 已添加',{exact:true}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.picks),[
    {revision:0,add:{kind:'generator',initial:{'set-machine':{id:'steam-engine',quality:'rare'}}}},
    {revision:1,add:{kind:'reactor',initial:{'set-neighbours':0}}},
    {revision:2,add:{kind:'process',initial:{'set-process':{provider:'field/test',revision:3,id:'{"serial":9007199254740993}'}}}},
  ]);
  assert.deepEqual(errors,[]);
  await page.close();
});
