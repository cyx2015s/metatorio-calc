const { withBrowser } = require('./browser-harness.cjs');
const {installNetworkPngMock}=require('./network-png-mock.cjs');
const {seed,waitFor}=require('./mechanic-layout.cjs');
const {routes,selectRoute,confirmRoute}=require('./route-fixture.cjs');
const {editSession,peerEdit}=require('./edit-session.cjs');
const assert=require('node:assert/strict');
const {isDeepStrictEqual}=require('node:util');

async function moveFirstDown(page,rows) {
  await rows.first().focus();
  for(const key of ['Space','ArrowDown','Space']) await page.keyboard.press(key);
}

async function openExample(browser,url,name,prepare,provider) {
  const extension = require('node:path').resolve(__dirname, '../../example/extensions',name);
  const read = file => JSON.parse(require('node:fs').readFileSync(require('node:path').join(extension, file), 'utf8'));
  const {projects} = read('sample.metatorio');
  projects[0].settings.time_scale = 'seconds';
  const factory = projects[0].scopes[0];
  const prototypes=read('dump.json');
  prepare?.(projects[0],factory,prototypes);
  const page = await browser.newPage({viewport:{width:1600,height:1000}});
  await editSession(page,projects,{extension:provider??extension,prototypes,solve:true});
  await page.goto(url);
  await page.evaluate(async () => { window.editor = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  const idle = () => page.waitForFunction(() => !window.editor.busy && !window.editor.isSolvingCurrent);
  const solve = async () => {
    await idle();
    return page.evaluate(async () => { await window.editor.recompute(); return window.editor.solve; });
  };
  return {page,factory,idle,solve};
}

async function chooseTargetSite(page, name, detail) {
  await page.getByRole('button',{name:'目标地点',exact:true}).click();
  const option = page.getByRole('dialog',{name:'目标地点',exact:true}).getByRole('button',{name,exact:true});
  if (detail) await option.getByText(detail).waitFor();
  await option.click();
}

async function checkWharf(browser, url) {
  const {page,factory,solve} = await openExample(browser,url,'barge');
  const supply = factory.external_inputs[0].flow;
  const body = {kind:'planet',name:'nauvis'};
  await chooseTargetSite(page,body.name);
  // The wharf requires discovery of the planet but its water cannot supply the surface.
  const unmet = [{...supply,location:body}];
  assert.deepEqual((await solve()).status.no_provider, unmet);
  await chooseTargetSite(page,'nauvis 码头',/wharf.*需解锁 nauvis/);
  assert.deepEqual((await solve()).report.supplies,[{resource:supply,amount:12,cost:24}]);
  await page.evaluate(() => window.editor.undo());
  assert.deepEqual((await solve()).status.no_provider, unmet);
  await page.close();
}

// The same item at a different depot or on a different channel cannot pay an order.
async function checkLogistics(browser, url) {
  const {page,factory,idle,solve} = await openExample(browser,url,'se-logistics');
  const [north,south] = factory.targets;
  const inputs = page.getByRole('region',{name:'外部输入',exact:true});
  const toggle = inputs.locator('button.panel-toggle');
  await toggle.waitFor();
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
  const supply = inputs.locator('[data-external-input-id]');
  const second = page.locator('.targets-panel .target-row').nth(1);
  await supply.waitFor();
  async function channel(row, value) {
    await row.getByRole('button',{name:'资源维度'}).click();
    await page.getByRole('dialog',{name:'资源维度'}).getByRole('combobox',{name:/channel/}).selectOption({label:value});
    await idle();
  }
  await supply.getByRole('button',{name:'外部输入地点'}).click();
  await page.getByRole('dialog',{name:'外部输入地点'}).getByRole('button',{name:/^depot/}).click();
  await idle();
  await channel(supply, 'north');
  const before = await solve();
  assert.deepEqual(before.status.no_provider, [south.flow]);
  await channel(second, 'north');
  const price = supply.getByRole('spinbutton');
  await price.fill('3');
  await price.press('Tab');
  const bought = await solve();
  assert.equal(bought.status.cost, 30);
  assert.deepEqual(bought.report.supplies, [{resource:north.flow, amount:10, cost:30}]);
  await page.evaluate(() => window.editor.undo());
  assert.deepEqual((await solve()).report.supplies, [{resource:north.flow, amount:10, cost:20}]);
  await page.evaluate(() => window.editor.undo());
  assert.deepEqual((await solve()).status.no_provider, [south.flow]);

  // Restore ground supply. Ask for depot stock, then for the orbital input
  // of its producer. Both machines must be added at their own terminal.
  await page.evaluate(async () => { await window.editor.undo(); await window.editor.undo(); });
  const modal = page.getByRole('dialog',{name:'供需建议'});
  const offer = title => modal.locator('.prefs-item').filter({hasText:title});
  async function add(title) {
    await offer(title).getByRole('button',{name:'添加',exact:true}).click();
    await offer(title).getByText('✓ 已添加').waitFor();
    await modal.getByRole('button',{name:'关闭',exact:true}).click();
  }
  await second.locator('.flow-ref .hover-icon').click({button:'right'});
  const full = '轨道分发（全速）';
  await offer(full).getByRole('button',{name:'试配'}).click();
  const preview = modal.getByRole('region',{name:'试配结果'});
  for (const [member,amount] of [['north','+6/s'], ['south','+4/s']])
    await preview.locator('div').filter({has:page.getByText(member,{exact:true})}).getByText(amount,{exact:true}).waitFor();
  await add(full);
  await page.getByRole('region',{name:'输入流量，可横向滚动'}).locator('.flow-chip').click({button:'right'});
  await offer(full).getByText('已存在',{exact:true}).waitFor();
  await add('地面发往轨道');
  const delivered = await solve();
  assert.deepEqual(delivered.report.supplies, [{resource:factory.external_inputs[0].flow,amount:10,cost:20}]);
  assert.deepEqual(delivered.status.mechanics.map(row => [row.location.id.id,row.amount]).sort(), [['ground',1],['orbit',1]]);

  // Neither installed process can move on its own. Change both the work
  // and its host in a single confirmation, without allocating another row.
  const rows = () => page.evaluate(() => window.editor.selectedScope.mechanics);
  const saved = await rows();
  const launch = saved.find(row => row.location.id.id === 'ground');
  const dispatch = saved.find(row => row.location.id.id === 'orbit');
  const card = page.locator('[data-mechanic-id="'+launch.id+'"]');
  await card.getByRole('button',{name:'更换生产方式'}).click();
  const picker = page.getByRole('dialog',{name:'选择生产方式'});
  await picker.getByRole('button',{name:'全部组合'}).click();
  await picker.locator('.choice').filter({hasText:full}).click();
  const confirm = page.getByRole('dialog',{name:'确认替换机制'});
  await confirm.getByRole('region',{name:'试配结果'}).locator('div').filter({hasText:'orbit'}).getByText('-10/s',{exact:true}).waitFor();
  assert.deepEqual(await rows(), saved);
  await confirm.getByRole('button',{name:'确认替换'}).click();
  await waitFor(async () => (await rows()).every(row => row.location.id.id === 'orbit'));
  assert.deepEqual(await rows(), saved.map(row => row.id === launch.id ? {...row,location:dispatch.location,mechanic:dispatch.mechanic} : row));
  assert.notEqual((await solve()).status.status, 'solved');
  await page.evaluate(() => window.editor.undo());
  assert.deepEqual(await rows(), saved);
  assert.deepEqual((await solve()).report.supplies, delivered.report.supplies);
  await page.close();
}

function installSilo(scope) {
  const normal=id=>({id,quality:'normal'});
  scope.mechanics.push({id:6,enabled:true,mechanic:{location:scope.external_inputs[0].flow.location,activity:{
    type:'recipe',recipe:normal('rocket-part'),machine:normal('large'),
  }}});
}

// The Lua extension shares the item picker and placement rules with installed
// families. Both legs must use the same platform, without borrowing a device.
async function checkParcel(browser,url) {
  const platform={kind:'space',site:'中转 / A:1'};
  const {page,factory,solve}=await openExample(browser,url,'parcel',(project,scope)=>{
    const home=scope.external_inputs[0].flow.location;
    project.planning={orbital_links:[home,scope.targets[0].flow.location].map(ground=>({ground,platform}))};
    installSilo(scope);
  });
  const button=(where,name)=>where.getByRole('button',{name,exact:true});
  const rows=()=>page.evaluate(()=>window.editor.selectedScope.mechanics);
  const modal=page.getByRole('dialog',{name:'供需建议'});
  const offer=title=>modal.locator('.prefs-item').filter({hasText:title});
  async function add(row,from,to) {
    await button(row,'试配').click();
    const rates=modal.getByRole('region',{name:'试配结果'});
    for(const [site,amount] of [[from,'-1/s'],[to,'+1/s']]) {
      await rates.locator('div').filter({hasText:site}).getByText(amount,{exact:true}).waitFor();
    }
    await button(row,'添加').click();
    await row.getByText('✓ 已添加').waitFor();
    await button(modal,'关闭').click();
  }
  await page.locator('.targets-panel .target-row .flow-ref .hover-icon').click({button:'right'});
  await add(offer('平台投件'),platform.site,'gleba');
  const incoming=(await rows()).at(-1);
  const card=id=>page.locator('[data-mechanic-id="'+id+'"]');
  const input=card(incoming.id).getByRole('region',{name:/^输入流量/});
  await input.locator('.flow-chip').click({button:'right'});
  const send=offer('地面发件');
  await send.waitFor();
  assert.ok(await button(send,'添加').isDisabled(),'the queried platform has two configured ground stations');
  await send.getByLabel('货运地面').selectOption({label:'nauvis'});
  await add(send,'nauvis',platform.site);
  const saved=await rows(), outgoing=saved.at(-1);
  assert.equal(saved.length,3);
  assert.notDeepEqual(incoming.mechanic.process,outgoing.mechanic.process);
  for(const [row,stock] of [[incoming,factory.targets[0]],[outgoing,factory.external_inputs[0]]]) {
    assert.equal(row.mechanic.process.provider,'parcel');
    assert.equal(row.mechanic.machine,undefined);
    assert.deepEqual(row.mechanic.item,stock.flow.flow.Item);
    assert.deepEqual(row.mechanic.peer,platform);
    assert.deepEqual(row.location,stock.flow.location);
  }
  const delivered=await solve();
  await card(outgoing.id).locator('.amount').filter({hasText:/1\s*系数\s*· 名义运量 1 件\/s/}).waitFor();
  assert.equal(delivered.status.cost,17);
  assert.equal(delivered.report.supplies.find(s=>s.resource.flow.Item?.id==='plate').amount,6);

  // Rebuild the UI from a full publication, then reverse the outbound
  // leg. The selected order must lose its source until this edit is undone.
  await page.reload();
  await card(outgoing.id).waitFor();
  await page.evaluate(async()=>{window.editor=(await import('/src/lib/runtime/store.svelte.ts')).runtime;});
  assert.deepEqual(await rows(),saved);
  await button(card(outgoing.id),'更换生产方式').click();
  const picker=page.getByRole('dialog',{name:'选择生产方式'});
  await picker.locator('.choice').filter({hasText:'地面发件'}).getByText(/当前/).waitFor();
  await picker.locator('.choice').filter({hasText:'平台投件'}).click();
  await button(picker,'选择物品并试配').click();
  const item=page.getByRole('dialog',{name:/^选择平台投件物品/}).getByLabel('搜索原型');
  await item.fill('crate');
  await item.press('Enter');
  const confirm=page.getByRole('dialog',{name:'确认替换机制'});
  await confirm.getByRole('region',{name:'试配结果'}).locator('div').filter({hasText:platform.site}).getByText('-1/s',{exact:true}).waitFor();
  assert.deepEqual(await rows(),saved);
  await button(confirm,'确认替换').click();
  await waitFor(async()=> (await rows()).at(-1).mechanic.process.id===incoming.mechanic.process.id);
  assert.deepEqual((await rows()).at(-1),{...outgoing,mechanic:incoming.mechanic});
  assert.notEqual((await solve()).status.status,'solved');
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual(await rows(),saved);
  assert.equal((await solve()).status.cost,17);
  await page.close();
}

// Use the powered loader from the Rust planning/delivery test. Select its
// item in the UI, then check the device and shipment are accounted separately.
async function checkLoader(browser,url) {
  const provider=require('node:path').resolve(__dirname,'../../crates/metatorio-factorio-lua/tests/processes/routes');
  const {page,factory,solve}=await openExample(browser,url,'parcel',(_,scope,dump)=>{
    installSilo(scope);
    dump.container={loader:{inventory_size:1,collision_box:[[0,0],[1,1]]}};
    dump.fluid={coolant:{default_temperature:15,max_temperature:100,heat_capacity:'1kJ'}};
    dump.item.crate.weight=600;
    Object.assign(dump['rocket-silo'].large,{lift_weight:1000,rocket_parts_required:3});
    const order=scope.targets[0];
    scope.external_inputs.push(
      {id:7,flow:{location:scope.external_inputs[0].flow.location,flow:'Electricity'},penalty:0.1},
      {id:8,flow:{location:order.flow.location,flow:{Fluid:{name:'coolant',temperature:[15,15]}}},penalty:3},
    );
    order.flow.location={kind:'space'};
    order.amount=3;
    scope.budgets[0].max=7;
  },provider);
  const search=(await selectRoute(page,'Load')).getByLabel('搜索原型');
  await search.fill('crate');
  await search.press('Enter');
  const preview=page.getByRole('region',{name:'试配结果'});
  await preview.getByText('+3/s',{exact:true}).waitFor();
  await preview.locator('div').filter({hasText:'gleba'}).getByText('-2/s',{exact:true}).waitFor();
  await confirmRoute(page);
  const result=await solve();
  assert.ok(Math.abs(result.status.cost-30.4)<1e-8,JSON.stringify(result.status));
  for(const [source,amount] of [[factory.external_inputs[2],20],[factory.external_inputs[3],2]]) {
    const purchase=result.report.supplies.find(t=>isDeepStrictEqual(t.resource,source.flow));
    assert.equal(purchase?.amount,amount);
  }
  await page.locator('.mech-card .amount').filter({hasText:/1\s*台\s*· 名义运量 3 件\/s/}).waitFor();
  await page.locator('.solve-panel').getByRole('tab',{name:/^建筑清单/}).click();
  const rows=page.locator('.bom-row');
  await rows.filter({hasText:'loader'}).getByText('1 台',{exact:true}).waitFor();
  await rows.filter({hasText:'crate'}).getByText('3 件/s',{exact:true}).waitFor();
  await page.close();
}

// The editor host supplies the real resource list, guard, document updates and history.
async function checkEditing(browser,url) {
  const page=await browser.newPage({viewport:{width:1600,height:1000}});
  const errors=[];
  page.on('pageerror',error=>errors.push(String(error)));
  const planets=['nauvis','vulcanus'];
  const normal=id=>({id,quality:'normal'});
  const planet=name=>({kind:'planet',name});
  const deposit={Entity:normal('coal')};
  const [nauvis,vulcanus]=planets.map(name=>({location:planet(name),flow:deposit}));
  // V = 2 and N + 3V = 8. Only the expression puts Nauvis on the map.
  const terms=[{id:401,flow:nauvis,coefficient:1},{id:402,flow:vulcanus,coefficient:3}];
  const assembly=(id,name,enabled)=>({id,enabled,mechanic:{
    type:'local',location:planet(name),mechanic:{
      type:'recipe',recipe:normal('iron-gear-wheel'),machine:normal('assembling-machine-2'),
    },
  }});
  await editSession(page,[{
    id:1,name:'宇宙外供',settings:{time_scale:'minutes',all_accessible:true},
    factories:[{id:17,name:'本地',settings:{planet:'nauvis'},strict_source:true,
        targets:[{id:1,flow:deposit,amount:2}],external_inputs:[{id:10,flow:'Heat',penalty:5}]}],
    universes:[{id:7,name:'星港',strict_source:true,targets:[{id:1,flow:vulcanus,amount:2}],
        target_expressions:[{id:301,constant:8,terms}]},
      {id:8,name:'生产线',mechanics:[
        assembly(101,'nauvis',false),assembly(102,'fulgora',true),
        {id:103,enabled:true,mechanic:{type:'rocket-export',location:planet('nauvis'),item:normal('iron-plate')}},
      ]},
    ],
  }],{catalog:true,solve:true});
  await page.goto(url,{timeout:60000});
  const harbor=page.getByTitle('切换到工厂：星港');
  await harbor.waitFor({timeout:60000});
  await page.evaluate(async()=>{
    window.editor=(await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  const snapshot=()=>page.evaluate(()=>{
    const editor=window.editor;
    return {
      inputs:editor.document.projects[0].scopes.find(({id})=>id===7).external_inputs,
      revision:editor.captureEdit(1).revision,diagnostic:editor.lastDiagnostic?.code??null,
      localSolve:editor.analysisVersion({project:1,target:17}).since,
      universeSolve:editor.analysisVersion({project:1,target:7}).since,
      history:editor.history,
    };
  });
  const idle=()=>page.waitForFunction(()=>!window.editor.busy && !window.editor.isSolvingCurrent);
  const readInputs=async()=>(await snapshot()).inputs;
  // The line host has no event bus. Use the same pinned read as reopening a tab.
  async function checkPurchases(cost,expected) {
    await idle();
    const result=await page.evaluate(async()=>{
      const editor=window.editor;
      if(editor.solve?.revision!==editor.captureEdit(1).revision) await editor.recompute();
      return editor.solve;
    });
    assert.equal(result.status.status,'solved');
    assert.equal(result.status.cost,cost);
    assert.equal(result.report.supplies.length,expected.length);
    assert.deepEqual(new Set(result.report.supplies),new Set(expected));
    const rows=page.locator('.solve-panel .transaction');
    for(const trade of expected) {
      const site=trade.resource.location?.site ?? trade.resource.location?.name;
      const row=site?rows.filter({hasText:site}):rows;
      await row.getByText(`${trade.amount*60}/min`,{exact:true}).waitFor();
      await row.getByText(`费用 ${trade.cost}`,{exact:true}).waitFor();
    }
  }
  const purchases=(amount,cost)=>checkPurchases(cost,[
    {resource:nauvis,amount,cost},{resource:vulcanus,amount:2,cost:0},
  ]);
  const ordinaryTable=()=>page.evaluate(()=>window.editor.document.projects[0].scopes.find(({id})=>id===17));
  const ordinary=await ordinaryTable();
  assert.deepEqual(ordinary.default_location,nauvis.location);
  assert.equal(ordinary.targets[0].location,undefined);
  await checkPurchases(0,[{resource:nauvis,amount:2,cost:0}]);
  // A single explicit exception changes the actual supply, not the table default.
  const chooseSite = async name => {
    await chooseTargetSite(page,name);
    await idle();
  };
  await chooseSite(/^vulcanus$/);
  assert.deepEqual((await ordinaryTable()).targets[0],{...ordinary.targets[0],location:vulcanus.location});
  await checkPurchases(0,[{resource:vulcanus,amount:2,cost:0}]);
  await chooseSite(/^跟随默认/);
  assert.deepEqual(await ordinaryTable(),ordinary);
  await checkPurchases(0,[{resource:nauvis,amount:2,cost:0}]);
  const environment=page.locator('summary').filter({hasText:'环境与约束'});
  await environment.click();
  const explore=page.getByLabel('自动规划可探索所有已解锁地点');
  assert.equal(await explore.isChecked(),false);
  await explore.check();
  await idle();
  assert.deepEqual(await ordinaryTable(),{...ordinary,discover_sites:true});
  await page.getByRole('button',{name:'撤销',exact:true}).click();
  await idle();
  assert.deepEqual(await ordinaryTable(),ordinary);
  await environment.click();
  await harbor.click();
  const inputsPanel=page.getByRole('region',{name:'外部输入',exact:true});
  const implicit=inputsPanel.locator('.implicit');
  const coal=name=>implicit.filter({has:page.getByTitle(name,{exact:true}),hasText:/煤炭|coal/});
  await waitFor(async()=>await coal('nauvis').count()===1 && await coal('vulcanus').count()===1,600);
  await purchases(2,0);
  const initial=await snapshot();
  const count=await implicit.count();
  assert.equal(await inputsPanel.locator('select').count(),0);
  if(await inputsPanel.locator('details:not([open])').count()) await inputsPanel.locator('summary').click();
  const price=coal('nauvis').getByRole('spinbutton');
  await price.fill('2');
  await price.press('Tab');
  await waitFor(async()=>await implicit.count()===count-1);
  assert.equal(await coal('nauvis').count(),0);
  assert.equal(await coal('vulcanus').count(),1);
  const promoted=await snapshot();
  assert.equal(promoted.inputs.length,1);
  assert.equal(promoted.inputs[0].penalty,120);
  assert.deepEqual(promoted.inputs[0].location,{kind:'planet',name:'nauvis'});
  assert.equal(promoted.localSolve,initial.localSolve);
  assert.ok(promoted.universeSolve>initial.universeSolve,'the old universe result no longer describes these prices');
  await purchases(2,240);

  // Doubling just the N coefficient halves the charged amount. Moving the
  // term must keep its coefficient, location and row identity together.
  const readTerms=()=>page.evaluate(()=>window.editor.selectedScope.target_expressions[0].terms);
  const original=await readTerms();
  assert.deepEqual(original,[{id:401,...nauvis,coefficient:1},{id:402,...vulcanus,coefficient:3}]);
  const changed=[{...original[0],coefficient:2},original[1]];
  await page.getByRole('button',{name:/目标表达式/}).click();

  // Move demand, then the price. The planet's original quote must not
  // suppress this other site's free deposit, even with the same flow.
  const north={...nauvis,location:{...nauvis.location,site:'北港 | A:1'}};
  const northPurchases=cost=>checkPurchases(cost,[
    {resource:north,amount:2,cost},{resource:vulcanus,amount:2,cost:0},
  ]);
  await page.getByRole('button',{name:'表达式项地点',exact:true}).first().click();
  const termSite=page.getByRole('dialog',{name:'表达式项地点'});
  await termSite.getByLabel('站点名称').fill(north.location.site);
  await termSite.getByRole('button',{name:'使用站点'}).click();
  await waitFor(async()=>(await readTerms())[0].location.site===north.location.site);
  assert.deepEqual(await readTerms(),[{...original[0],...north},original[1]]);
  await northPurchases(0);
  await inputsPanel.getByRole('button',{name:'外部输入地点',exact:true}).click();
  await page.getByRole('dialog',{name:'外部输入地点',exact:true}).getByRole('button',{name:/北港/}).click();
  await waitFor(async()=>(await readInputs())[0].location.site===north.location.site);
  await northPurchases(240);
  // A different site may have the same display name after whitespace folding.
  // Moving only the quote must leave the original deposit free.
  await inputsPanel.getByRole('button',{name:'外部输入地点',exact:true}).click();
  const priceSite=page.getByRole('dialog',{name:'外部输入地点',exact:true});
  const applySite=priceSite.getByRole('button',{name:'使用站点'});
  await priceSite.getByLabel('站点名称').fill('   ');
  assert.equal(await applySite.isDisabled(),true);
  const neighbor=north.location.site+' ';
  await priceSite.getByLabel('站点名称').fill(neighbor);
  await applySite.click();
  await waitFor(async()=>(await readInputs())[0].location.site===neighbor);
  await northPurchases(0);
  await page.evaluate(()=>window.editor.undo());
  await northPurchases(240);
  await page.evaluate(()=>window.editor.undo());
  await northPurchases(0);
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual(await readTerms(),original);
  assert.deepEqual(await readInputs(),promoted.inputs);
  await purchases(2,240);

  const coefficient=page.getByLabel('表达式系数').first();
  await coefficient.fill('2');
  await coefficient.press('Tab');
  await waitFor(async()=>(await readTerms())[0].coefficient===2);
  assert.deepEqual(await readTerms(),changed);
  await purchases(1,120);
  const edited=await snapshot();
  await moveFirstDown(page,page.locator('.expr-term'));
  await waitFor(async()=>(await readTerms())[0].id===402);
  await idle();
  assert.deepEqual(await readTerms(),[changed[1],changed[0]]);
  assert.equal((await snapshot()).universeSolve,edited.universeSolve);
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual(await readTerms(),changed);
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual(await readTerms(),original);
  await purchases(2,240);
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual(await readInputs(),[]);
  await purchases(2,0);
  await page.evaluate(()=>window.editor.redo());
  assert.deepEqual(await readInputs(),promoted.inputs);
  await inputsPanel.getByRole('button',{name:'外部输入地点',exact:true}).click();
  await page.getByRole('dialog',{name:'外部输入地点',exact:true}).getByRole('button',{name:'太空',exact:true}).click();
  await waitFor(async()=>(await readInputs())[0]?.location.kind==='space');
  const orbit=implicit.filter({has:page.getByTitle('太空',{exact:true})});
  await waitFor(async()=>await orbit.count()>0);
  assert.equal(await implicit.count(),count+await orbit.count());
  assert.equal(await coal('nauvis').count(),1);
  await purchases(2,0);
  await inputsPanel.getByRole('button',{name:'移除外部输入',exact:true}).click();
  await waitFor(async()=>(await readInputs()).length===0 && await implicit.count()===count);
  assert.equal(await orbit.count(),0);
  const defaults=inputsPanel.getByRole('button',{name:'外部输入默认地点',exact:true});
  await defaults.click();
  await page.getByRole('dialog',{name:'外部输入默认地点'}).getByRole('button',{name:'nauvis',exact:true}).click();
  await inputsPanel.getByRole('button',{name:'+ 免费电力与热量',exact:true}).click();
  await waitFor(async()=>(await readInputs()).length===2);
  const free=location=>['Electricity','Heat'].map(flow=>({location,flow,penalty:0}));
  const prices=free({kind:'planet',name:'nauvis'});
  const priceRow=({flow,location,penalty})=>({flow,location,penalty});
  assert.deepEqual((await readInputs()).map(priceRow),prices);
  assert.equal(await inputsPanel.getByRole('button',{name:'已接入免费电力与热量',exact:true}).isDisabled(),true);
  const priced=await snapshot();
  const inputRows=inputsPanel.locator('.input-row:not(.implicit)');
  await waitFor(async()=>(await inputRows.count())===2);
  await moveFirstDown(page,inputRows);
  await waitFor(async()=>(await readInputs())[0]?.flow==='Heat');
  assert.deepEqual(await readInputs(),[...priced.inputs].reverse());
  assert.equal((await snapshot()).universeSolve,priced.universeSolve,'reordering prices keeps the solution');
  const editHeat = inputRows.first().locator('.flow-ref .hover-icon');
  const temperature = page.locator('.direct-panel').getByRole('spinbutton');
  const applyHeat = page.locator('.direct-panel').getByRole('button',{name:'确定',exact:true});
  await editHeat.click();
  assert.equal(await temperature.inputValue(), '');
  await temperature.fill('15');
  assert.equal(await applyHeat.isDisabled(), true);
  await temperature.fill('4999.99');
  await applyHeat.click();
  await waitFor(async()=>(await readInputs())[0]?.flow.HeatAt?.temperature===4999.99);
  await inputRows.first().getByText(/4999\.99/).waitFor();
  await editHeat.click();
  assert.equal(await temperature.inputValue(), '4999.99');
  await temperature.fill('');
  await applyHeat.click();
  await waitFor(async()=>(await readInputs())[0]?.flow==='Heat');
  const heatCost=inputRows.first().getByRole('spinbutton');
  await heatCost.fill('2.5');
  await heatCost.press('Tab');
  await waitFor(async()=>(await readInputs())[0].penalty===2.5e-6);
  const localInputs=await readInputs();
  await inputsPanel.getByRole('button',{name:'+ 添加外部输入',exact:true}).click();
  await page.getByRole('dialog',{name:'添加外部输入流'}).getByRole('button',{name:'热',exact:true}).click();
  await page.getByRole('dialog',{name:'添加外部输入流'}).getByRole('button',{name:'添加',exact:true}).click();
  await page.getByText(/已保留原价 2\.5（每 MW）/).waitFor();
  await waitFor(()=>heatCost.evaluate(el=>el===document.activeElement));
  assert.deepEqual(await readInputs(),localInputs);
  const beforeDefault=await snapshot();
  await defaults.click();
  await page.getByRole('dialog',{name:'外部输入默认地点'}).getByRole('button',{name:'太空',exact:true}).click();
  assert.equal((await snapshot()).revision,beforeDefault.revision,'default location stays local');
  await inputsPanel.getByRole('button',{name:'+ 免费电力与热量',exact:true}).click();
  await waitFor(async()=>(await readInputs()).length===4);
  const allInputs=await readInputs();
  assert.deepEqual(allInputs.slice(0,2),localInputs,'free space supplies must preserve planet prices');
  assert.deepEqual(allInputs.slice(2).map(priceRow),free({kind:'space'}));
  await idle();
  const beforeConflict=await snapshot();
  await inputRows.first().getByRole('button',{name:'外部输入地点',exact:true}).click();
  await page.getByRole('dialog',{name:'外部输入地点',exact:true}).getByRole('button',{name:'太空',exact:true}).click();
  const spaceHeat=allInputs.find(row=>row.location.kind==='space' && row.flow==='Heat');
  await page.getByText('该资源已有外供 #'+spaceHeat.id,{exact:false}).first().waitFor();
  await idle();
  assert.deepEqual(await snapshot(),{...beforeConflict,diagnostic:'duplicate-external-price'});
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual(await readInputs(),localInputs,'one undo removes both space prices and preserves the planet');
  await page.evaluate(()=>window.editor.redo());
  assert.deepEqual(await readInputs(),allInputs);
  await defaults.click();
  await page.getByRole('dialog',{name:'外部输入默认地点'}).getByRole('button',{name:'nauvis',exact:true}).click();
  const beforeOrders=await snapshot();
  for (const ordered of [[...allInputs].reverse(),allInputs]) {
    await page.evaluate(async ids=>{
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      await runtime.reorderExternalInputs(ids,{project:1,target:7});
    },ordered.map(row=>row.id));
    assert.deepEqual(await readInputs(),ordered);
  }
  assert.equal((await snapshot()).universeSolve,beforeOrders.universeSolve,'whole-list moves preserve the solution');

  // The two #7 tables report the same rejected grade. A local failure must
  // not offer a repair at the harbor's current default site.
  const unchanged=await snapshot();
  const failure=page.locator('.err-strip [data-diagnostic-code="invalid-flow"]');
  for (const [target,location] of [[17,null],[7,north.location]]) {
    const resource={location,flow:{HeatAt:{temperature:15}}};
    const rejected=await page.evaluate(async({target,resource})=>{
      const action={target:{add:{resource,amount:1}}};
      try { await window.editor.send({scope:'edit',action:{project:1,target,action}}); }
      catch { return window.editor.lastDiagnostic?.flows; }
    },{target,resource});
    assert.deepEqual(rejected,[resource]);
    assert.deepEqual(await snapshot(),{...unchanged,diagnostic:'invalid-flow'});
    const flow=failure.locator('.flow-ref');
    await flow.waitFor();
    if (!location) {
      assert.equal(await flow.getByRole('button').count(),0);
      continue;
    }
    await failure.getByText(/北港/).waitFor();
    await flow.getByRole('button').click();
    const suggestions=page.getByRole('dialog',{name:'供需建议'});
    await suggestions.getByText(/北港/).waitFor();
    await suggestions.getByRole('button',{name:'关闭',exact:true}).click();
  }
  await checkMechanicMenus(page);
  // Reorder an inactive mixed factory without selecting it or moving any of its stock.
  const tabs = page.getByTitle(/^(当前|切换到)工厂：/);
  await harbor.click({button:'right'});
  await page.getByRole('button',{name:'向前移动一位'}).click();
  await page.waitForFunction(()=>!window.editor.busy && window.editor.selectedProject.scopes[0].id===7);
  assert.deepEqual(await tabs.allInnerTexts(), ['星港','本地','生产线']);
  assert.deepEqual(await page.evaluate(()=>window.editor.selectedTarget), 8);
  assert.deepEqual(await readInputs(),allInputs);
  assert.deepEqual(await ordinaryTable(),ordinary);
  await page.getByRole('button',{name:'撤销',exact:true}).click();
  await page.waitForFunction(()=>!window.editor.busy && window.editor.selectedProject.scopes[0].id===17);
  assert.deepEqual(await tabs.allInnerTexts(), ['本地','星港','生产线']);
  assert.deepEqual(errors,[]);
  await page.close();
  console.log('Factory edits passed: defaults, explicit sites, discovery, purchases, reorder, transport and stale menus.');
}

async function checkMechanicMenus(page) {
  await page.getByTitle('切换到工厂：生产线').click();
  const card=page.locator('[data-mechanic-id="101"]');
  await card.waitFor();
  const place=card.getByRole('button',{name:'机制地点',exact:true});
  const fulgora=page.getByRole('dialog',{name:'机制地点',exact:true}).getByRole('button',{name:'fulgora',exact:true});
  const more=row=>row.getByRole('button',{name:/^更多机制操作/});
  const menuItem=name=>page.getByRole('menuitem',{name,exact:true});
  const snapshot=()=>page.evaluate(()=>({
    rows:window.editor.selectedScope.mechanics,
    guard:window.editor.captureEdit(1),
    history:window.editor.activeHistory,
    generation:window.editor.analysisVersion({project:1,target:8}).since,
  }));
  const writes=()=>page.evaluate(()=>window.__layoutCalls.filter(c=>c.command==='dispatch').map(c=>c.args));
  // A second editor enables the row and undoes that exact write before
  // this window receives a publication. Its contents match, its guard must not.
  async function rejectOldMenu(choice) {
    const before=await snapshot();
    const expected=await peerEdit(page,{
      scope:'edit',action:{project:1,target:8,action:{
        'mechanic-list':{'set-enabled':{mechanic:101,enabled:true}},
      }},
    },{scope:'history',action:{project:1,action:'undo'}});
    const restored=await snapshot();
    assert.deepEqual(restored.rows,before.rows);
    assert.ok(restored.guard.revision>expected.revision);
    assert.ok(restored.generation>before.generation);
    assert.ok(restored.history?.redo);
    const count=(await writes()).length;
    await choice.click();
    await page.waitForFunction(n=>window.__layoutCalls.filter(c=>c.command==='dispatch').length>n &&
      !window.editor.busy && window.editor.lastDiagnostic?.code==='stale-edit',count);
    const sent=(await writes()).slice(count);
    assert.equal(sent.length,1);
    assert.deepEqual(sent[0].expected,expected);
    assert.deepEqual(await snapshot(),restored);
    return restored.guard;
  }

  await place.click();
  const fresh=await rejectOldMenu(fulgora);
  await place.click();
  await fulgora.click();
  await page.waitForFunction(()=>!window.editor.busy && window.editor.selectedScope.mechanics[0].location.name==='fulgora');
  assert.deepEqual((await writes()).at(-1).expected,fresh);
  await page.mouse.move(1200,80);
  await page.getByRole('tooltip').waitFor({state:'detached'});
  for(const label of ['克隆机制','移除机制']){
    await more(card).click();
    await rejectOldMenu(menuItem(label));
  }

  // Disabled clones retain the row. Active clones also have to pass the
  // installed profile's checks on the same recipe and machine.
  async function cloneRow() {
    const initial=(await snapshot()).rows;
    await more(card).click();
    await menuItem('克隆机制').click();
    await page.waitForFunction(n=>!window.editor.busy && window.editor.selectedScope.mechanics.length===n+1,initial.length);
    const rows=(await snapshot()).rows;
    const copy=rows[1];
    assert.deepEqual([rows[0], ...rows.slice(2)],initial);
    assert.ok(!initial.some(row=>row.id===copy.id));
    assert.deepEqual(copy,{...initial[0],id:copy.id});
    const clone=page.locator('[data-mechanic-id="'+copy.id+'"]');
    await clone.waitFor();
    return {clone,copy,initial};
  }
  const {clone,copy,initial}=await cloneRow();
  assert.equal(copy.enabled,false);
  await more(clone).press('Enter');
  await menuItem('移除机制').press('Enter');
  await clone.waitFor({state:'detached'});
  assert.deepEqual((await snapshot()).rows,initial);
  await card.getByRole('switch').click();
  await page.waitForFunction(()=>!window.editor.busy && window.editor.selectedScope.mechanics[0].enabled);
  const active=await cloneRow();
  assert.equal(active.copy.enabled,true);
  // Remove only the clone's site component, leaving its recipe intact.
  await active.clone.getByRole('button',{name:'机制地点',exact:true}).click();
  await page.getByRole('dialog',{name:'机制地点'}).getByRole('button',{name:/^跟随默认/}).click();
  await waitFor(async()=>!(await snapshot()).rows[1].location);
  const {location, ...inherited}=active.copy;
  assert.deepEqual((await snapshot()).rows[1],inherited);
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual((await snapshot()).rows[1],active.copy);

  // A platform referenced by a single transport is already reusable
  // for production. Choosing it binds the ground end to that orbit.
  const rocket=page.locator('[data-mechanic-id="103"]');
  const platformButton=rocket.getByRole('button',{name:'货运平台'});
  const platformMenu=page.getByRole('dialog',{name:'货运平台'});
  const cargo=async()=>(await snapshot()).rows.find(row=>row.id===103);
  const before=await cargo();
  await platformButton.click();
  await platformMenu.getByLabel('站点环境').selectOption({label:'nauvis轨道'});
  await platformMenu.getByLabel('站点名称').fill('前哨');
  await platformMenu.getByRole('button',{name:'使用站点'}).click();
  await waitFor(async()=>(await cargo()).mechanic.peer.site==='前哨');
  const platform={kind:'space',orbit:'nauvis',site:'前哨'};
  assert.deepEqual(await cargo(),{...before,mechanic:{...before.mechanic,peer:platform}});
  const ground=rocket.getByRole('button',{name:'机制地点',exact:true});
  const menu=page.getByRole('dialog',{name:'机制地点',exact:true});
  await ground.click();
  await menu.waitFor();
  assert.equal(await fulgora.count(),0);
  await menu.getByRole('button',{name:'关闭'}).click();
  await place.click();
  await menu.getByRole('button',{name:/前哨/}).click();
  await waitFor(async()=>(await snapshot()).rows[0].location.site==='前哨');
  assert.deepEqual((await snapshot()).rows[0].location,platform);
  await page.evaluate(()=>window.editor.undo());
  await checkOrbitalLinks(page,{ground:before.location,platform});
  assert.deepEqual((await cargo()).mechanic.peer,platform,'planning permissions leave manual connections alone');
  const transports=(await snapshot()).rows;
  const item=(await selectRoute(page,'轨道投送','nauvis','nauvis轨道 · 前哨')).getByLabel('搜索原型');
  await item.fill('iron-plate');
  await item.press('Enter');
  const rates=page.getByRole('dialog',{name:'确认运输配置'}).getByRole('region',{name:'试配结果'});
  await rates.getByText('-1/s',{exact:true}).waitFor();
  await rates.getByText('nauvis轨道 · 前哨',{exact:true}).waitFor();
  await rates.getByText('+1/s',{exact:true}).waitFor();
  assert.deepEqual((await snapshot()).rows,transports);
  await confirmRoute(page);
  await waitFor(async()=>(await snapshot()).rows.length===transports.length+1);
  const drop=(await snapshot()).rows.at(-1);
  assert.deepEqual(drop.location,before.location);
  assert.equal(drop.mechanic.type,'process');
  assert.notDeepEqual(drop.mechanic.process,before.mechanic.process);
  assert.deepEqual(drop.mechanic,{...before.mechanic,process:drop.mechanic.process,peer:platform});
  await page.evaluate(()=>window.editor.undo());
  assert.deepEqual((await snapshot()).rows,transports);
  await platformButton.click();
  await platformMenu.getByRole('button',{name:'太空',exact:true}).click();
  await waitFor(async()=>!(await cargo()).mechanic.peer.site);
  await ground.click();
  await fulgora.click();
  await waitFor(async()=>(await cargo()).location.name==='fulgora');
  assert.deepEqual((await cargo()).mechanic,before.mechanic);
}

async function checkOrbitalLinks(page,link) {
  await page.getByRole('button',{name:'规划偏好',exact:true}).click();
  const prefs=page.getByRole('dialog',{name:'规划偏好',exact:true});
  const button=name=>prefs.getByRole('button',{name,exact:true});
  const open=async owner=>{
    await button(owner).click();
    await prefs.locator('summary').filter({hasText:'自动货运'}).click();
  };
  const read=()=>page.evaluate(()=>({
    project:window.editor.projectDefaults.planning.orbital_links ?? null,
    active:window.editor.selectedProject.planning.orbital_links ?? null,
    local:window.editor.selectedScope.overrides?.filter(o=>o.field==='orbital_links').map(o=>o.value) ?? [],
  }));
  const save=async()=>{
    const apply=button('应用货运设置');
    await apply.click();
    await apply.waitFor({state:'detached'});
  };
  await open('项目默认');
  const original=await read();
  await button('+ 添加连接').click();
  // Select the actual origin, independently of catalog sort order.
  await button('连接地面').click();
  await page.getByRole('dialog',{name:'连接地面'}).getByRole('button',{name:link.ground.name,exact:true}).click();
  await button('连接平台').click();
  await page.getByRole('dialog',{name:'连接平台'}).getByRole('button',{name:/前哨/}).click();
  assert.deepEqual(await read(),original);
  await save();
  const inherited={project:[link],active:[link],local:[]};
  assert.deepEqual(await read(),inherited);
  await open('当前工厂');
  await button('不自动运货').click();
  await save();
  const disabled={project:[link],active:[],local:[[]]};
  assert.deepEqual(await read(),disabled);
  await button('默认网络').click();
  await save();
  assert.deepEqual(await read(),{project:[link],active:null,local:[null]});
  await button('完成').click();
  for (const previous of [disabled,inherited,original]) {
    await page.evaluate(()=>window.editor.undo());
    assert.deepEqual(await read(),previous);
  }
}

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5214) }, async (browser, url) => {
  await checkWharf(browser,url);
  await checkLogistics(browser,url);
  await checkParcel(browser,url);
  await checkLoader(browser,url);
  await checkEditing(browser,url);
  // Keep delayed solve events and network rendering on a separate page with a controlled clock.
  const page=await browser.newPage({viewport:{width:1600,height:1000}});page.setDefaultTimeout(15000);
  const errors=[];page.on('pageerror',e=>errors.push(String(e)));
  await seed(page, 5, false, routes);
  await page.addInitScript(()=>{
   const doc=window.__layoutDocument,p=doc.projects[0],planet=name=>({kind:'planet',name}),q=id=>({id,quality:'normal'}),flow={Item:q('iron-plate')};
   const local=(id,location)=>({id,enabled:true,location,mechanic:structuredClone(p.scopes[0].mechanics[0].mechanic)});
   const u={id:7, discover_sites:true, settings:{planet:null,surface:null},name:'宇宙工厂',external_inputs:[],strict_source:true,strict_sink:false,
    mechanics:[local(101,planet('nauvis')),local(102,planet('fulgora')),
     {id:103,enabled:true,location:planet('nauvis'),mechanic:{type:'process',process:window.__testRoutes[0].process,peer:{kind:'space'},item:q('iron-plate')}}],
    targets:[{id:201,location:planet('nauvis'),flow:{Fluid:{name:'water',temperature:[15,15]}},amount:1},
     {id:202,location:{kind:'space'},flow,amount:2}],
    target_expressions:[]};
   p.scopes.push(u);
   const raw=window.__TAURI_INTERNALS__.invoke;let next=500,revision=0,inputs=0;
   const create=({kind,fields},location)=>{
     if(!['recipe','process'].includes(kind))throw Error('unexpected network insertion');
     const row=kind==='recipe'?local(0,location):{enabled:true,location,mechanic:{type:kind}};
     for(const field of fields){
       if(field.select)row.mechanic[field.select.role]=field.select.value;
       else if(field['set-peer'])row.mechanic.peer=field['set-peer'];
       else throw Error('Unexpected field in fixture');
     }
     const {item,peer,process}=row.mechanic;
     if(kind==='process' && (!item||!peer||!window.__testProcess(process)?.route))throw Error('Incomplete shipment');
     return row;
   };
   const ports=({id,location,mechanic})=>{
     const route=mechanic.process && window.__testProcess(mechanic.process)?.route;
     if(!route)return [[{location,flow},id===102?-1:1]];
     const at=(port,amount)=>[{location:port.end==='host'?location:mechanic.peer,flow:{Item:mechanic.item}},amount];
     return [at(route.input,-1),at(route.output,1)];
   };
   window.__universeWrites=[];window.__universeSolves=0;window.__locationIcons=[];window.__pngExports=[];
   window.__TAURI_INTERNALS__.invoke=async(command,args={})=>{
    if(command==='catalog_index') return window.__testPlanetCatalog(await raw(command,args));
    if(command==='sync_document') {
     const snapshot=await raw(command,args);
     window.__universeRevision=()=>revision;
     snapshot.revision=revision;
     snapshot.solve_generations.find(([id,t])=>id===p.id && t===u.id)[2]=inputs;
     return snapshot;
    }
    if(command==='cancel_analysis') return;
    if(command==='analyze_factory'){
     window.__requestedScope=args.request.scope;
     const pricedResource={location:planet('nauvis'),flow};
     const {location,mechanic}=u.mechanics.find(m=>m.id===103);
     return {frontier_ticket:crypto.randomUUID(), report:{revision,solver:'highs',strict_source:true,strict_sink:false,variables:5,constraints:4,
      result:{frontier:{budget:48,tolerance:1e-6,solves:4,pending:0,
       points:[{x:4,y:1,cost:4,exchange:null,mechanics:[{id:103,column:{location,mechanic},amount:1}],
        supplies:[{resource:pricedResource,amount:1,cost:2}],binding:[pricedResource],limits:[]}]}}}};
    }
    if(command==='icon'){
     window.__locationIcons.push(args);
     const canvas=document.createElement('canvas');canvas.width=canvas.height=64;const ctx=canvas.getContext('2d');
     ctx.fillStyle=args.ty==='planet'?'#348ba8':args.name==='space-platform-starter-pack'?'#795f91':'#9b9b9b';
     ctx.fillRect(0,0,64,64);ctx.fillStyle='#fff';ctx.font='bold 14px sans-serif';ctx.fillText(args.name.slice(0,3),6,35);
     return Array.from(atob(canvas.toDataURL().split(',')[1]),c=>c.charCodeAt(0));
    }
    if(command==='suggest')return window.__suggestions([{name:'iron-plate',role:'producer',preset:{kind:'recipe',fields:[{select:{role:'recipe',value:{id:'iron-plate',quality:'normal'}}}]}}]);
    const plan=command==='dispatch' && args.message.scope==='edit' && args.message.action.action.solve==='auto-plan';
    if((command==='solve_scope' && args.target===u.id) || plan) {
     window.__universeSolves++;
      const changed=plan && !u.mechanics.some(e=>e.id===104);
      if(plan) {
      window.__planArgs=JSON.parse(JSON.stringify({message:args.message, expected:args.expected}));
      if(changed){u.mechanics.push(local(104,planet('nauvis')),local(105,planet('fulgora')));inputs=++revision;}
     }
     await new Promise(r=>setTimeout(r,40));
     const solution={session:'browser',project:1,scope:u.id,revision,status:{status:'solved',cost:12.345,
      mechanics:u.mechanics.map(e=>({mechanic:e.id,location:e.location,amount:0.5,cost:4})),
      flows:u.targets.map(({location,flow,amount})=>({resource:{location,flow},amount}))}};
     if (revision === 0) solution.report = {
       supplies: [{resource:{location:planet('fulgora'),flow:'Electricity'},amount:2e6,cost:0}],
       disposals: [{resource:{location:planet('nauvis'),flow},amount:1e-20,cost:-2}],
     };
     if(!plan) return solution;
     await window.__publishSolve(solution);
     return {revision,changed,created:{},commands:[],history:window.__layoutEdits.history};
    }
    if(command==='preview_template' && args.request.scope===u.id){
     const row=create(args.template,args.location);
     return {configuration:row.mechanic,site:null,expansion:{flows:ports(row),returns:[]}};
    }
    if(command==='mechanic_preview_batch' && args.request.scope===u.id)return args.rows.map(([index,id])=>{
     const row=u.mechanics[index];
     return row?.id===id?{id,flows:ports(row),error:null,solar_balance:null}:null;
    });
    if(command==='dispatch' && args.message.scope==='edit' && args.message.action.target === u.id){
     if(args.message.action.project!==1)throw Error('wrong universe');
     const message=JSON.parse(JSON.stringify(args.message)),a=message.action.action;
     window.__universeWrites.push(message);
     const list=a['mechanic-list'];
     const orderOnly=a.target?.reorder||list?.reorder||list?.['set-order'];
     if(orderOnly && args.expected?.revision!==revision)throw Error('stale drag');
     if(list?.['set-enabled']){
      window.__listEdit={list,expected:args.expected};
      if(args.expected?.revision!==revision)throw {code:'stale-edit',message:'机制已变更'};
     }
     const find=id=>u.mechanics.find(e=>e.id===id);
     const created={mechanics:[]};
     let receipt;
     if(a['add-mechanic']){
      const {location,mechanic}=a['add-mechanic'];
      if(!location || args.expected?.revision!==revision)
       throw Error('missing location or stale insertion');
      const entry=create(mechanic,location);
      entry.id=next++;
      created.mechanics.push(entry.id);
      u.mechanics.push(entry);
     } else if(a['set-mechanic-location']){
      if(args.expected?.revision!==revision)throw {code:'stale-edit',message:'机制地点已变更'};
      const v=a['set-mechanic-location'];
      find(v.mechanic).location=v.location;
     } else {
      // Reuse the layout fixture while controlling delivery of solve events.
      receipt=await raw(command,args);
      if(!receipt.changed)return {...receipt, revision};
     }
     ++revision;
     if(!orderOnly){
      inputs=revision;
      await window.__publishSolve(await window.__TAURI_INTERNALS__.invoke('solve_scope',{project:p.id,target:u.id}));
     }
     return {revision,changed:true,created:receipt?.created??created,commands:[],history:window.__layoutEdits.history};
    }
    return raw(command,args);
   };
  });
  await page.addInitScript(installNetworkPngMock);
  await page.goto(url);
  // Cold Vite startup precedes the timed gestures. The mock mutates the
  // backing document before the asynchronous solve and sync complete.
  await page.waitForFunction(()=>!!window.__universeRevision, undefined, {timeout:60000});
  await page.evaluate(async()=>{
    const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
    window.__publishedUniverse=()=>runtime.captureEdit(1).revision === window.__universeRevision()
      ? runtime.document?.projects[0].scopes[1] : undefined;
  });

  await page.getByRole('button',{name:'宇宙工厂',exact:true}).click();
  await page.locator('.mech-card').first().waitFor();
  assert.equal(await page.getByRole('button',{name:'求解',exact:true}).count(),0);
  assert.equal(await page.getByRole('tab',{name:/工厂/}).count(),1);
  assert.equal(await page.locator('.universe-page').count(),0);
  assert.equal(await page.locator('.mech-card').count(),3);
  await waitFor(async()=>(await page.locator('.cost-value').textContent())==='12.345');
  assert.equal(await page.locator('.solve-panel .metrics').getByText('2 台', {exact:true}).count(), 1,
    '两个星球各使用 0.5 台同品质机器，需要准备两台');
  const trades = page.locator('.solve-panel .transactions');
  const power = trades.filter({hasText:'实际外供'});
  await power.getByText('fulgora', {exact:true}).waitFor();
  await power.getByText('2 MW', {exact:true}).waitFor();
  await power.getByText('费用 0', {exact:true}).waitFor();
  const disposal = trades.filter({hasText:'实际处置'});
  await disposal.getByText('nauvis', {exact:true}).waitFor();
  await disposal.getByText('6.000e-19/min', {exact:true}).waitFor();
  await disposal.getByText('费用 -2', {exact:true}).waitFor();
  assert.equal(await page.locator('.solve-panel .metrics').getByText('0 W', {exact:true}).count(), 1,
    '外供不能计入机制净发电');
  const defaults=page.getByRole('button',{name:'外部输入默认地点',exact:true});
  const rocket=page.locator('[data-mechanic-id="103"]');
  const checkCargo=async row=>{
    await row.locator('.metadata .amount').filter({hasText:'件/s'}).waitFor();
    assert.equal(await row.getByRole('button',{name:/按重量|按槽位|发射设置/}).count(),0);
    await row.getByRole('button',{name:'机制地点',exact:true}).click();
    const choices=page.getByRole('dialog',{name:'机制地点',exact:true});
    await choices.getByRole('button',{name:'nauvis',exact:true}).waitFor();
    assert.equal(await choices.getByRole('button',{name:'太空',exact:true}).count(),0);
    await choices.getByRole('button',{name:'关闭',exact:true}).click();
  };
  await checkCargo(rocket);
  // Existing cargo edits use the same item action as local mechanisms. The
  // transport row keeps its location and does not acquire an item-launch mode.
  for(const [id,label] of [['iron-ore','铁矿石'],['iron-plate','铁板']]){
    await rocket.getByRole('button',{name:/^更换运输物品：/}).click();
    const picker=page.getByRole('dialog',{name:'选择运送物品',exact:true});
    await picker.getByLabel('搜索原型').fill(id);
    await picker.getByRole('button',{name:label,exact:true}).dblclick();
    await picker.waitFor({state:'detached'});
    await rocket.getByRole('button',{name:`更换运输物品：${label}`,exact:true}).waitFor();
    const edit=await page.evaluate(()=>window.__universeWrites.at(-1));
    await waitFor(async()=>await trades.count()===0);
    assert.deepEqual(edit,{scope:'edit',action:{project:1,target:7,action:{
      mechanic:{mechanic:103,action:{select:{role:'item',value:{id,quality:'normal'}}}},
    }}});
  }
  const card=page.locator('[data-mechanic-id="101"]');
  const ordinaryBeforeModuleEdit=await page.evaluate(()=>JSON.stringify(window.__layoutDocument.projects[0].scopes[0]));
  await card.locator('button.config-preview').click();
  await page.getByTitle('移除塔内插件',{exact:true}).click();
  await waitFor(async()=>page.evaluate(()=>window.__layoutDocument.projects[0].scopes[1].mechanics[0].mechanic.modules.beacons[0].modules.length===0));
  const moduleWrite=await page.evaluate(()=>window.__universeWrites.find(w=>w.action.action.mechanic?.action.module?.['remove-beacon-module']));
  assert.deepEqual(moduleWrite,{scope:'edit',action:{project:1,target:7,action:{mechanic:{mechanic:101,action:{module:{'remove-beacon-module':{beacon:0,module:0}}}}}}});
  assert.equal(await page.evaluate(()=>JSON.stringify(window.__layoutDocument.projects[0].scopes[0])),ordinaryBeforeModuleEdit);
  await page.keyboard.press('Escape');
  await waitFor(async()=>page.evaluate(()=>!!window.__publishedUniverse()));
  const solvesBefore=await page.evaluate(()=>window.__universeSolves);
  const clickRevision=await page.evaluate(()=>window.__universeRevision());
  await card.getByRole('switch').click();
  await waitFor(async()=>page.evaluate(()=>window.__universeWrites.some(w=>w.action.action['mechanic-list']?.['set-enabled'])));
  await page.waitForTimeout(250);assert.equal(await page.evaluate(()=>window.__universeSolves),solvesBefore+1,'backend dispatch supplies result without timer-based duplicate solve');
  assert.equal(await page.evaluate(()=>window.__listEdit.expected.revision),clickRevision,'direct toggle uses the click revision');
  const menuItem=name=>page.getByRole('menuitem',{name,exact:true});
  const rows=()=>page.evaluate(()=>window.__publishedUniverse()?.mechanics);
  await waitFor(async()=>!!(await rows()));
  const before=await page.evaluate(()=>JSON.stringify(window.__layoutDocument.projects[0].scopes[0]));
  // Crossing the endpoints sorts them but preserves a wide range touching
  // the default grade, including the fractional upper bound in the projection.
  await page.getByLabel('期望温度下限（℃）').fill('120.125');await page.getByLabel('期望温度下限（℃）').press('Tab');
  await page.waitForFunction(()=>window.__publishedUniverse()?.targets[0].flow.Fluid.temperature[1]===120.125);
  assert.deepEqual(await page.evaluate(()=>window.__publishedUniverse().targets[0]),{
    id:201,location:{kind:'planet',name:'nauvis'},flow:{Fluid:{name:'water',temperature:[15,120.125]}},amount:1,
  });
  await moveFirstDown(page,page.locator('.targets-panel .rows > .row-item'));
  await page.waitForFunction(()=>window.__publishedUniverse()?.targets[0].id===202);
  await page.locator('.targets-panel .flow-ref').first().locator('.hover-icon').click();
  await page.getByRole('textbox',{name:'搜索原型'}).waitFor();await page.keyboard.press('Escape');
  await page.mouse.move(1200,80);await page.getByRole('tooltip').waitFor({state:'detached'});
  await page.getByRole('tab',{name:/项目/}).click();await page.getByLabel('时间刻度').waitFor();await page.getByRole('tab',{name:/工厂/}).click();
  const planRevision=await page.evaluate(()=>window.__universeRevision());
  await page.getByRole('button',{name:'自动规划',exact:true}).click();
  await waitFor(async()=>(await page.locator('.mech-card').count())===5);
  assert.deepEqual(await page.evaluate(()=>window.__planArgs), {
   message:{scope:'edit',action:{project:1,target:7,action:{solve:'auto-plan'}}},
   expected:{session:'browser',project:1,revision:planRevision,context_generation:0},
  });
  await waitFor(async()=>(await page.locator('.cost-value').textContent())==='12.345');
  if(process.env.UNIVERSE_LIST_SCREENSHOT)await page.screenshot({path:process.env.UNIVERSE_LIST_SCREENSHOT});
  await page.getByRole('button',{name:'网络',exact:true}).click();
  const canvas=page.getByRole('group',{name:'生产网络画布'});await canvas.waitFor();
  await waitFor(async()=>canvas.evaluate(el=>!!el._cyreg?.cy&&el._cyreg.cy.nodes().length>=5),600);
  const labels=await canvas.evaluate(el=>el._cyreg.cy.nodes().map(n=>n.data('label')));
  assert.ok(labels.every(s=>!s.includes('fulgora')));await waitFor(async()=>canvas.evaluate(el=>el._cyreg.cy.nodes().some(n=>String(n.style('background-width')).includes('40%'))));
  assert.ok(await page.evaluate(()=>window.__locationIcons.some(i=>i.ty==='item'&&i.name==='space-platform-starter-pack')));
  await canvas.evaluate(el=>el._cyreg.cy.nodes().filter(n=>n.data('kind')==='mechanic').first().emit('tap'));
  await page.locator('.edit-card [data-mechanic-editor]').waitFor();
  const editing=await page.locator('.edit-card [data-mechanic-editor]').getAttribute('data-mechanic-editor');
  await page.locator('.edit-card').getByRole('switch').click();
  await waitFor(async()=>(await page.locator('.edit-card [data-mechanic-editor]').getAttribute('data-mechanic-editor'))===editing);
  const siteOfEditor=async()=>(await rows())?.find(row=>row.id===Number(editing))?.location.name;
  await waitFor(async()=>!!(await siteOfEditor()));
  const destination=(await siteOfEditor())==='nauvis'?'fulgora':'nauvis';
  await page.locator('.edit-card').getByRole('button',{name:'机制地点',exact:true}).click();
  await page.getByRole('dialog',{name:'机制地点',exact:true}).getByRole('button',{name:destination,exact:true}).click();
  await waitFor(async()=>await siteOfEditor()===destination);
  await waitFor(async()=>(await page.locator('.edit-card [data-mechanic-editor]').getAttribute('data-mechanic-editor'))===editing);
  await waitFor(async()=>(await page.locator('.cost-value').textContent())==='12.345');
  if(process.env.UNIVERSE_NETWORK_SCREENSHOT)await page.screenshot({path:process.env.UNIVERSE_NETWORK_SCREENSHOT});
  async function exportUniversePng() {
    const before=await page.evaluate(()=>window.__pngExports.length);
    const save=page.getByRole('button',{name:'导出 PNG',exact:true});
    await save.click();
    // The button changes names during export. Wait for this PNG's final
    // bytes or an error, including the full-size graph wider than 8192 px.
    await page.waitForFunction(index=>window.__pngExports[index]?.bytes.length ||
      !!document.querySelector('.network-view [role=alert]'),before,{timeout:60000});
    assert.equal(await page.locator('.network-view [role=alert]').count(),0,await page.locator('.network-view').innerText());
    assert.ok(await save.isEnabled());
    assert.equal(await page.evaluate(()=>window.__pngExports.length),before+1);
    const bytes=Buffer.from(await page.evaluate(()=>window.__pngExports.at(-1).bytes.slice(0,24)));
    assert.equal(bytes.subarray(1,4).toString(),'PNG');
    return bytes;
  }
  await exportUniversePng();
  // Confirm no export can observe the old graph in the 100 ms debounce
  // window. Sample immediately after Svelte flushes the change, before ELK.
  const regroup = await page.getByLabel('按地点聚类').evaluate(async toggle => {
    toggle.click();
    await new Promise(resolve => setTimeout(resolve, 0));
    const view = document.querySelector('.network-view');
    const png = [...view.querySelectorAll('button')].find(b => b.textContent.trim() === '导出 PNG');
    return [toggle.checked, view.dataset.networkReady, png.disabled];
  });
  assert.deepEqual(regroup, [true, 'false', true]);
  await waitFor(async()=>canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="location"]').length===3));
  assert.ok(await canvas.evaluate(el=>el._cyreg.cy.nodes().filter(n=>n.data('kind')!=='location').every(n=>n.parent().length===1)));
  await exportUniversePng();
  const groupFont=await canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="location"]').first().numericStyle('font-size'));
  await page.getByLabel('网络显示大小',{exact:true}).selectOption('2');
  await waitFor(async()=>await canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="location"]').first().numericStyle('font-size'))===groupFont*2);
  // Export above the former arbitrary 8192-pixel side limit at original size.
  await canvas.evaluate(el=>{el._cyreg.cy.nodes().filter(n=>!n.isParent()).last().position({x:9000,y:1000});});
  const originalBounds=await canvas.evaluate(el=>{const b=el._cyreg.cy.elements().boundingBox();return {w:Math.ceil(b.w),h:Math.ceil(b.h)};});
  const largePng = await exportUniversePng();
  assert.ok(originalBounds.w>8192);
  assert.equal(largePng.readUInt32BE(16),originalBounds.w);
  assert.equal(largePng.readUInt32BE(20),originalBounds.h);
  assert.doesNotMatch(await page.locator('.export-status').textContent(),/缩小/);
  // Native transfer errors abort the temporary export and remain retryable.
  const aborts=await page.evaluate(()=>window.__pngAborts);
  await page.evaluate(()=>window.__failPngTile=true);
  await page.getByRole('button',{name:'导出 PNG',exact:true}).click();
  await waitFor(async()=>await page.getByRole('button',{name:'导出 PNG',exact:true}).isEnabled());
  assert.match(await page.locator('.network-view [role=alert]').textContent(),/PNG 导出失败.*分区传输失败/);
  assert.equal(await page.evaluate(()=>window.__pngAborts),aborts+1);
  assert.equal(await page.evaluate(()=>window.__pngExports.at(-1).bytes.length),0);
  await page.evaluate(()=>window.__failPngTile=false);
  await page.getByRole('button',{name:'列表',exact:true}).click();
  assert.equal(await page.locator('.location-heading').count(),2);
  const originalOrder=await page.evaluate(()=>window.__layoutDocument.projects[0].scopes[1].mechanics.map(e=>e.id));
  await page.getByLabel('按地点聚类').uncheck();assert.equal(await page.locator('.location-heading').count(),0);
  assert.deepEqual(await page.evaluate(()=>window.__layoutDocument.projects[0].scopes[1].mechanics.map(e=>e.id)),originalOrder);
  for(const {title} of routes) {
   const dialog=await selectRoute(page,title,'nauvis');
   await dialog.getByLabel('搜索原型').fill('iron-plate');
   await dialog.getByRole('button',{name:'铁板',exact:true}).dblclick();
   await dialog.waitFor({state:'detached'});
   await confirmRoute(page);
  }
  await waitFor(async()=>page.evaluate(()=>window.__layoutDocument.projects[0].scopes[1].mechanics.filter(e=>e.mechanic.peer).length===3));
  assert.deepEqual(await page.evaluate(()=>window.__layoutDocument.projects[0].scopes[1].mechanics.slice(-2).map(e=>e.mechanic.process)),routes.map(r=>r.process));
  await page.getByRole('button',{name:'网络',exact:true}).click();
  await page.getByLabel('按地点聚类').check();
  await waitFor(async()=>canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="location"]').length===3),600);
  const grouped=await canvas.evaluate(el=>{
    const cy=el._cyreg.cy,transports=window.__layoutDocument.projects[0].scopes[1].mechanics.filter(e=>e.mechanic.peer);
    return {edges:cy.edges().map(e=>({from:e.source().parent().id(),to:e.target().parent().id()})),
      transports:transports.map(t=>({input:window.__testProcess(t.mechanic.process).route.input.end,links:cy.getElementById(`m:${t.id}`).connectedEdges().map(e=>({source:e.source().id(),target:e.target().id()}))}))};
  });
  assert.ok(grouped.edges.length>0&&grouped.edges.every(e=>e.from===e.to),'only intra-partition edges are drawn');
  assert.equal(grouped.transports.length,3);
  assert.ok(grouped.transports.every(t=>t.links.length>0),'local transport connections are retained');
  const inbound=grouped.transports.filter(t=>t.input==='peer');
  assert.equal(inbound.length,1);
  assert.ok(inbound[0].links.every(e=>e.source.startsWith('m:')));
  if(process.env.CLUSTER_TRANSPORT_SCREENSHOT){await canvas.evaluate(el=>{el._cyreg.cy.fit(undefined,40);});await page.screenshot({path:process.env.CLUSTER_TRANSPORT_SCREENSHOT});}
  await exportUniversePng();
  await page.getByLabel('按地点聚类').uncheck();
  await waitFor(async()=>canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="location"]').length===0));
  assert.ok(await canvas.evaluate(el=>el._cyreg.cy.edges().some(e=>{
    const nodes=el._cyreg.cy,from=nodes.getElementById(e.source().id()).data('label'),to=nodes.getElementById(e.target().id()).data('label');
    return (from.includes('火箭发运')&&to.includes('铁板'))||(from.includes('铁板')&&to.includes('轨道投送'));
  })), 'ordinary mode restores transport connections');
  await page.getByRole('button',{name:'列表',exact:true}).click();
  assert.equal(await page.evaluate(()=>JSON.stringify(window.__layoutDocument.projects[0].scopes[0])),before);
  const scopeStrip = page.getByRole('group', { name: '地点快速筛选', exact: true });
  await scopeStrip.getByRole('button',{name:/fulgora/}).click();
  await page.locator('.targets-panel .row-item').first().locator('.hover-icon').first().click({button:'right'});
  const beforeSuggestion=await page.evaluate(()=>window.__universeWrites.length);
  await page.getByRole('button',{name:'添加',exact:true}).click();
  await waitFor(async()=>page.evaluate(()=>window.__universeWrites.some(w=>w.action.action['add-mechanic']?.mechanic.fields?.length)));
  assert.equal(await page.evaluate(()=>window.__layoutDocument.projects[0].scopes[1].mechanics.at(-1).location.kind),'space');
  await page.getByRole('button',{name:'✓ 已添加',exact:true}).waitFor();
  const insertion=(location,kind,...fields)=>({scope:'edit',action:{project:1,target:7,action:{
    'add-mechanic':{location,mechanic:{kind,fields}},
  }}});
  assert.deepEqual(await page.evaluate(n=>window.__universeWrites.slice(n),beforeSuggestion),
    [insertion({kind:'space'},'recipe',{select:{role:'recipe',value:{id:'iron-plate',quality:'normal'}}})]);
  await page.getByRole('button',{name:'关闭',exact:true}).click();
  assert.equal(await scopeStrip.getByRole('button',{name:/^全部/}).getAttribute('aria-pressed'),'true',
    'a space-target recommendation must be visible even when editing a planet');
  // Stage 2 cross-view verification: universe scope strip filters both list & network, and SolvePanel traces flows.
  await scopeStrip.getByRole('button', { name: /fulgora/ }).click();
  await waitFor(async () => (await page.locator('.mech-card').count()) < 8);
  await page.getByRole('button', { name: '网络', exact: true }).click();
  await waitFor(async () => await page.getByRole('region', { name: '机制网络视图' }).getAttribute('data-network-ready') === 'true');
  assert.equal(await page.locator('.network-filter').count(), 0, 'scope strip filtering must not pop open network-filter');
  await scopeStrip.getByRole('button', { name: /^全部/ }).click();
  await waitFor(async () => await page.getByRole('region', { name: '机制网络视图' }).getAttribute('data-network-ready') === 'true');
  const solvePanel = page.locator('.solve-panel');
  await solvePanel.getByRole('button',{name:/帕累托前沿/}).click();
  const analysis=page.getByRole('dialog',{name:'工厂优化分析'});
  await analysis.getByText('两个指标在容差内同优').waitFor();
  assert.deepEqual(await page.evaluate(()=>window.__requestedScope),7);
  await analysis.getByRole('button',{name:/^外供 /}).click();
  await analysis.locator('.list').getByText(/铁板|iron-plate/).first().waitFor();
  await analysis.getByRole('button',{name:'关闭工厂分析'}).click();
  await solvePanel.getByRole('tab', { name: /^建筑清单/ }).click();
  await solvePanel.getByText('机器与装置', { exact: true }).waitFor();
  await solvePanel.getByRole('tab', { name: /^流平衡/ }).click();
  await solvePanel.getByRole('button', { name: /^更多流量操作/ }).first().click();
  await page.getByRole('menuitem', { name: '筛选产出机制' }).click();
  await waitFor(async () => await page.getByRole('button', { name: '列表', exact: true }).getAttribute('aria-pressed') === 'true');
  await page.getByRole('button', { name: '清除筛选', exact: true }).click();

  // Trace the same iron at different ports. Row locations belong to the
  // planets, even when exporting to or dropping from space.
  const table=await rows(),beforeTrace=await page.evaluate(()=>window.__universeWrites.length);
  const filter=page.getByRole('region',{name:'机制流筛选'});
  const checkList=async expected=>{
    await filter.getByText(`显示 ${expected.length} / ${table.length} 个机制`,{exact:true}).waitFor();
    const ids=await page.locator('.mech-card').evaluateAll(cards=>cards.map(c=>Number(c.dataset.mechanicId)));
    assert.deepEqual(ids,expected.map(row=>row.id));
  };
  const exports=table.filter(row=>row.mechanic.process?.id===routes[0].process.id);
  const drops=table.filter(row=>row.mechanic.process?.id===routes[1].process.id);
  assert.equal(exports.length,2);
  assert.equal(drops.length,1);
  await scopeStrip.getByRole('button',{name:/太空/}).click();
  await solvePanel.getByRole('button',{name:/^更多流量操作.*铁板/}).click();
  await menuItem('筛选产出机制').click();
  await filter.getByRole('button',{name:/产出地点.*太空/}).waitFor();
  assert.equal(await scopeStrip.getByRole('button',{name:/^全部/}).getAttribute('aria-pressed'),'true');
  await checkList(table.filter(row=>exports.includes(row)||row.location.kind==='space'));
  await rocket.getByRole('region',{name:/^输出流量/}).locator('.flow-chip').click();
  await menuItem('筛选消耗机制').click();
  await filter.getByRole('button',{name:/消耗地点.*太空/}).waitFor();
  await checkList(drops);
  const drop=page.locator(`[data-mechanic-id="${drops[0].id}"]`);
  await checkCargo(drop);
  await drop.getByRole('button',{name:/^更换运输物品：/}).click();
  const picker=page.getByRole('dialog',{name:'选择运送物品',exact:true});
  await picker.waitFor();
  await page.keyboard.press('Escape');
  await picker.waitFor({state:'detached'});
  await filter.getByTitle('取消消耗地点限制').click();
  const consumers=table.filter(row=>row.mechanic.peer||row.id===102);
  await checkList(consumers);
  await scopeStrip.getByRole('button',{name:/fulgora/}).click();
  const localConsumers=consumers.filter(row=>row.location.name==='fulgora');
  await checkList(localConsumers);
  await page.getByRole('button',{name:'网络',exact:true}).click();
  await filter.getByText(`显示 ${localConsumers.length} / ${table.length} 个机制`,{exact:true}).waitFor();
  await waitFor(async()=>await page.getByRole('region',{name:'机制网络视图'}).getAttribute('data-network-ready')==='true');
  assert.equal(await canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="mechanic"]').length),localConsumers.length);
  await filter.getByRole('button',{name:'清除筛选',exact:true}).click();
  assert.equal(await scopeStrip.getByRole('button',{name:/fulgora/}).getAttribute('aria-pressed'),'true');
  await scopeStrip.getByRole('button',{name:/^全部/}).click();
  assert.equal(await page.evaluate(()=>window.__universeWrites.length),beforeTrace);
  // Changing a supply destination must not silently move targets or cargo to a
  // hidden site. The guard must also survive the target's own publication.
  await page.getByRole('button',{name:'列表',exact:true}).click();
  const site=page.getByRole('button',{name:'新增机制与目标地点',exact:true});
  await scopeStrip.getByRole('button',{name:/fulgora/}).click();
  await defaults.click();
  await page.getByRole('dialog',{name:'外部输入默认地点'}).getByRole('button',{name:'太空',exact:true}).click();
  assert.match(await defaults.getAttribute('title'),/太空/);
  assert.match(await site.getAttribute('title'),/fulgora/);
  await page.getByRole('button',{name:'+ 添加目标',exact:true}).click();
  const targetSearch=page.getByRole('dialog',{name:'添加生产目标'}).getByLabel('搜索原型');
  await targetSearch.fill('铁矿石');
  await targetSearch.press('Enter');
  await waitFor(async()=>page.evaluate(()=>window.__publishedUniverse()?.targets.at(-1).flow.Item?.id==='iron-ore'));
  assert.deepEqual(await page.evaluate(()=>window.__publishedUniverse().targets.at(-1).location),
    {kind:'planet',name:'fulgora'});
  assert.match(await defaults.getAttribute('title'),/太空/);
  const beforeCargo=await page.evaluate(()=>window.__universeWrites.length);
  const transportPicker=await selectRoute(page,routes[1].title);
  await transportPicker.getByLabel('搜索原型').fill('iron-plate');
  await transportPicker.locator('.q-chip[aria-label="稀有"]').click();
  await transportPicker.getByRole('button',{name:'铁板',exact:true}).click();
  await page.getByRole('dialog',{name:'确认运输配置'}).waitFor();
  assert.equal(await page.evaluate(()=>window.__universeWrites.length),beforeCargo);
  await confirmRoute(page);
  await waitFor(async()=>(await rows())?.length===table.length+1);
  const cargo=(await rows()).at(-1);
  assert.deepEqual(cargo.location,{kind:'planet',name:'fulgora'});
  assert.deepEqual(cargo.mechanic,{type:'process',process:routes[1].process,peer:{kind:'space'},item:{id:'iron-plate',quality:'rare'}});
  assert.deepEqual(await page.evaluate(n=>window.__universeWrites.slice(n),beforeCargo),
    [insertion(cargo.location,'process',{select:{role:'process',value:routes[1].process}},
      {select:{role:'item',value:cargo.mechanic.item}},{'set-peer':cargo.mechanic.peer})]);
  await page.locator('[data-mechanic-id="'+cargo.id+'"]').waitFor();
  assert.equal(await scopeStrip.getByRole('button',{name:/fulgora/}).getAttribute('aria-pressed'),'true');
  await page.getByRole('button',{name:'65 机制 · 混合品质',exact:true}).click();await page.getByRole('button',{name:'列表',exact:true}).click();await page.locator('.mech-card').first().waitFor();
  assert.match(await page.getByRole('button',{name:'机制地点',exact:true}).first().getAttribute('title'),/跟随默认/);
  await page.getByRole('button',{name:'宇宙工厂',exact:true}).click();
  assert.match(await site.getAttribute('title'),/跟随默认/);
  assert.match(await defaults.getAttribute('title'),/跟随默认/);
  // Same context ID, a new catalog without the old default planet.
  await page.evaluate(async()=>{
    const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
    const catalog=runtime.catalogIndex;
    runtime.catalogIndex={...catalog,locations:catalog.locations.filter(p=>p.name!=='nauvis'&&p.orbit!=='nauvis')};
  });
  assert.match(await site.getAttribute('title'),/跟随默认/);
  assert.match(await defaults.getAttribute('title'),/跟随默认/);
  await site.click();
  const choices=page.getByRole('dialog',{name:'新增机制与目标地点',exact:true});
  await choices.getByRole('button',{name:'fulgora',exact:true}).waitFor();
  assert.equal(await choices.getByRole('button',{name:'nauvis',exact:true}).count(),0);
  await page.keyboard.press('Escape');
  assert.deepEqual(errors,[]);
  console.log('Mixed workshop passed: tabs, temperature, cargo, solved panels, graph export and sibling isolation.');
}).catch(e=>{console.error(e);process.exitCode=1});
