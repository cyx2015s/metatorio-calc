const assert = require('node:assert/strict');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const {routes}=require('./route-fixture.cjs');

// A replacement recommendation provider can repeat a prototype, preset or
// role. Each insertion forwards the preset unchanged, including secondary settings.
withBrowser({ port:Number(process.env.UI_TEST_PORT || 5381) }, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1280,height:850}});
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await seed(page, 3, false, routes);
  await page.addInitScript(() => {
    const factory = window.__layoutDocument.projects[0].scopes[0];
    const q = (id, quality='normal') => ({id, quality});
    const engine = quality => ({type:'generator', machine:q('steam-engine', quality), fluid:'steam', input:165});
    factory.mechanics[1].mechanic = engine('normal');
    factory.mechanics[2].mechanic = {type:'item-fuel', item:q('coal')};
    const process = id => ({ provider:'field/test',revision:3,id });
    const machine = q('assembling-machine-2','rare');
    const press = ['press', 'press/press'].map(provider => ({
      title:'压制', machine, tile:null, process:{provider,revision:1,id:'stamp'},
    }));
    factory.mechanics.push({id:4,enabled:true,mechanic:{type:'process',machine,process:process('{"serial":9007199254740992}')}});
    const satellite = q('satellite','legendary');
    factory.mechanics.push({id:5,enabled:true,mechanic:{type:'item-launch',item:satellite,launch:'weight'}});
    const preset = (kind, ...fields) => ({kind,fields});
    const gen = (quality, role, note, t = 165) => ({
      name:'steam-engine', preset:preset('generator', {select:{role:'machine',value:q('steam-engine', quality)}}, {select:{role:'fluid',value:'steam'}}, {'set-temperature':{input:t}}), role, note,
    });
    window.__testProcesses.push(...press);
    const items = [
      {name:'外部运送', role:'producer', preset:preset('process',{select:{role:'process',value:window.__testRoutes[1].process}},{select:{role:'item',value:q('belt','legendary')}})},
      gen('normal','producer','基础方案'), gen('normal','producer','高温方案',500), gen('rare','producer','第一推荐'),
      gen('rare','producer','相同推荐'), gen('rare','consumer','另一角色'),
      ...['normal','rare'].flatMap(quality => [
        {name:'iron-plate', role:'producer', preset:preset('recipe',{select:{role:'recipe',value:q('iron-plate',quality)}})},
        {name:'coal', role:'consumer', preset:preset('item-fuel',{select:{role:'item',value:q('coal',quality)}})},
      ]),
      {name:'自选机型', role:'producer', preset:preset('recipe',{select:{role:'machine',value:q('assembling-machine-2')}})},
      ...['{"serial":9007199254740992}', '{"serial":9007199254740993}', 'retired'].map(id => ({
        name:'field/test/'+id+'@3',role:'producer',preset:preset('process',{select:{role:'process',value:process(id)}}),
      })),
      ...press.map(({process}) => ({
        name:process.provider+'/stamp@1', role:'producer', preset:preset('process',{select:{role:'process',value:process}}),
      })),
      ...[0, 2].map(count => ({name:'nuclear-reactor', role:'producer', preset:preset('reactor',{'set-neighbours':count})})),
      ...['weight', 'slots', {silo:'industrial-silo'}].map(launch => ({
        name:'satellite', role:'consumer', preset:preset('item-launch',{select:{role:'item',value:satellite}}, {'set-launch':launch}),
      })),
    ];
    let revision = 0;
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.picks = [];
    window.trials = [];
    window.__TAURI_INTERNALS__.invoke = async (cmd,args) => {
      if (cmd === 'suggest') return window.__suggestions(items, args.search, {
        '500 ℃':[2], '盐湖':[12], 'industrial-silo':[20],
      });
      if (cmd === 'preview_template') {
        window.trials.push(structuredClone(args));
        const t=args.template.fields[2]['set-temperature'].input;
        if (t===500) await new Promise(resolve => window.releaseTrial = resolve);
        return {configuration:engine('rare'), controls:null, site:null, expansion:{
          flows:[[{location:null,flow:'Electricity'},t===500?9999:25]], returns:[[{location:null,flow:{Item:q('iron-plate')}},-2,2]]}};
      }
      if (cmd === 'dispatch' && args.message.action?.action?.['add-mechanic']) {
        const {message, expected} = JSON.parse(JSON.stringify(args));
        const {mechanic:add} = message.action.action['add-mechanic'];
        window.picks.push({message, revision:expected?.revision});
        if (!revision) await new Promise(resolve => { window.finishPick = resolve; });
        const id = 100 + revision;
        const mechanic = add.kind === 'generator' ? {...engine(add.fields[0].select.value.quality),fluid:add.fields[1].select.value,input:add.fields[2]['set-temperature'].input}
          : add.kind === 'process' ? {type:'process',machine,process:add.fields[0].select.value}
          : add.kind === 'item-launch' ? {type:add.kind,item:add.fields[0].select.value,launch:add.fields[1]['set-launch']}
          : {type:'reactor', machine:q(''), neighbours:add.fields[0]['set-neighbours'], fuel:null};
        factory.mechanics.push({id, enabled:true, mechanic});
        return {revision:++revision, changed:true, created:{mechanics:[id]}, commands:[], history:window.__layoutEdits.history};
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
  assert.equal(await rows.count(),21);
  assert.ok(await add('外部运送').isDisabled());
  assert.equal(await row('外部运送').getByRole('button',{name:'试配'}).count(),0);
  assert.deepEqual(await page.evaluate(() => trials),[],'offering a list never expands it eagerly');
  for (const provider of ['press','press/press']) {
    assert.equal(await row('压制 · '+provider+' @1 · 组装机 2 型').count(),1);
  }
  assert.equal(await existing('循环抽取 · 湖面'),1);
  assert.equal(await existing('循环抽取 · 盐湖'),0);
  assert.ok(await add('生产方式不可用').isDisabled());
  for (const text of ['基础方案','物品品质 · 普通','配方品质 · 普通','自选机型']) assert.equal(await existing(text),1,text);
  for (const text of ['高温方案','第一推荐','物品品质 · 稀有','配方品质 · 稀有','另一角色']) assert.equal(await existing(text),0,text);
  await search.fill('500 ℃');
  await waitFor(async () => await rows.count() === 1);
  assert.match(await rows.textContent(), /高温方案/);
  await search.fill('steam-engine');
  await waitFor(async () => await rows.count() === 5);
  assert.equal(await rows.getByText('设备品质 · 稀有',{exact:true}).count(),3);
  const trial = text => row(text).getByRole('button',{name:'试配'});
  await trial('高温方案').click();
  await page.waitForFunction(() => !!window.releaseTrial);
  await trial('第一推荐').click();
  const result = modal.getByRole('region',{name:'试配结果'});
  await result.getByText('+25 W',{exact:true}).waitFor();
  assert.match(await result.textContent(),/输入 2\/s · 返还 2\/s/);
  await page.evaluate(async () => { releaseTrial(); await new Promise(resolve => requestAnimationFrame(resolve)); });
  assert.doesNotMatch(await result.textContent(),/9999/,'a late preview belongs to its original choice');
  const lookups = await page.evaluate(() => trials);
  assert.equal(lookups.length,2);
  assert.deepEqual(lookups[1].request.scope,2);
  assert.equal(lookups[1].request.revision,0);
  assert.equal(lookups[1].location,null);
  assert.equal(lookups[1].template.fields[2]['set-temperature'].input,165);
  assert.deepEqual(await page.evaluate(() => picks),[]);
  await add('第一推荐').click();
  await waitFor(() => page.evaluate(() => !!window.finishPick));
  assert.ok(await source.isDisabled(), 'do not replace the list while inserting a candidate');
  assert.equal(await modal.getByText('添加中…',{exact:true}).count(),1);
  assert.ok(await add('另一角色').isDisabled());
  await search.fill('coal');
  await waitFor(async () => await rows.count() === 2);
  await page.evaluate(() => window.finishPick());
  await search.fill('steam-engine');
  await row('第一推荐').getByText('✓ 已添加',{exact:true}).waitFor();
  assert.ok(await source.isEnabled());
  assert.ok(await add('相同推荐').isEnabled());
  assert.ok(await add('另一角色').isEnabled());
  assert.equal(await existing('另一角色'),1);
  await search.fill('nuclear-reactor');
  await waitFor(async () => await rows.count() === 2);
  await add('相邻数 0').click();
  await row('相邻数 0').getByText('✓ 已添加',{exact:true}).waitFor();
  assert.ok(await add('相邻数 2').isEnabled());
  await search.fill('盐湖');
  await waitFor(async () => await rows.count() === 1);
  assert.doesNotMatch(await rows.textContent(),/9007199254740993/);
  await add('循环抽取 · 盐湖').click();
  await row('循环抽取 · 盐湖').getByText('✓ 已添加',{exact:true}).waitFor();
  await search.fill('satellite');
  await waitFor(async () => await rows.count() === 3);
  assert.equal(await existing('按重量'),1);
  assert.equal(await existing('按堆叠槽位'),0);
  assert.equal(await existing('指定发射井 industrial-silo'),0);
  await search.fill('industrial-silo');
  await waitFor(async () => await rows.count() === 1);
  await add('指定发射井 industrial-silo').click();
  await row('指定发射井 industrial-silo').getByText('✓ 已添加',{exact:true}).waitFor();
  const expected = [
    {revision:0,add:{kind:'generator',fields:[{select:{role:'machine',value:{id:'steam-engine',quality:'rare'}}},{select:{role:'fluid',value:'steam'}},{'set-temperature':{input:165}}]}},
    {revision:1,add:{kind:'reactor',fields:[{'set-neighbours':0}]}},
    {revision:2,add:{kind:'process',fields:[{select:{role:'process',value:{provider:'field/test',revision:3,id:'{"serial":9007199254740993}'}}}]}},
    {revision:3,add:{kind:'item-launch',fields:[{select:{role:'item',value:{id:'satellite',quality:'legendary'}}},{'set-launch':{silo:'industrial-silo'}}]}},
  ].map(({revision, add}) => ({revision, message:{scope:'edit',action:{
    project:1, target:2, action:{'add-mechanic':{mechanic:add}},
  }}}));
  assert.deepEqual(await page.evaluate(() => window.picks),expected);
  assert.deepEqual(errors,[]);
  await page.close();
});
