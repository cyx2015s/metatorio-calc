const { withBrowser } = require('./browser-harness.cjs');
const { seed, waitFor } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5201) }, async (browser, url) => {
    const page = await browser.newPage({viewport:{width:1600,height:1100}}), errors=[];
    page.on('pageerror',error=>errors.push(String(error)));
    await seed(page,96);
    await page.addInitScript(()=>{
      let failed=false;
      window.__expandRow=async args=>{
        await new Promise(resolve=>setTimeout(resolve,12));
        if(args.mechanic===95&&!failed){failed=true;throw Error('retryable expansion error')}
        const item=(id,quality='normal')=>({Item:{id,quality}}), water=(lo,hi)=>({Fluid:{name:'water',temperature:[lo,hi]}});
        switch(args.mechanic){
          case 1:return [[item('iron-plate'),1],[water(0,15),-2],['Electricity',-24000]];
          case 2:return [[item('iron-plate','rare'),1],[water(-0.25,15),-2],[item('steel-plate'),0]];
          case 3:return [[item('iron-plate','legendary'),-1],[item('steel-plate'),1]];
          case 4:return [[item('iron-plate','rare'),1],[{Fluid:{name:'steam',temperature:[165,165]}},1],[{HeatAt:{temperature:4999.99}},-100]];
          case 5:return [['Heat',100]];
          case 96:return [[item(window.__filterOrbit?'steel-plate':'iron-plate',window.__changed96?'rare':'legendary'),1],[water(15,100),-2]];
          default:return [[item('coal'),1],['Electricity',-10]];
        }
      };
    });
    await page.goto(url);
    await page.locator('.mech-card').first().waitFor();
    await waitFor(async()=>await page.evaluate(()=>window.__layoutCalls.filter(c=>c.command==='fixture:expand').length>0));
    assert.ok(await page.evaluate(()=>window.__layoutCalls.filter(c=>c.command==='fixture:expand').length)<96,'unused feature preserves virtual lazy expansion');
    await page.getByRole('button',{name:'筛选',exact:true}).click();
    const panel=page.getByRole('region',{name:'机制流筛选'});
    await panel.getByText('1 个机制读取失败，尚未判定').waitFor();
    await panel.getByRole('button',{name:'重试',exact:true}).click();
    await waitFor(async()=>!(await panel.textContent()).includes('正在读取')&&!(await panel.textContent()).includes('读取失败'));
    const calls=await page.evaluate(()=>window.__layoutCalls.filter(c=>c.command==='fixture:expand'));
    assert.equal(calls.length,97,'each expansion is cached, with one failed request retried');
    assert.equal(new Set(calls.map(c=>c.args.mechanic)).size,96,'offscreen mechanisms are indexed');
    const rows=page.locator('.mech-list [data-mechanic-row]');
    const rowIds=async()=>rows.evaluateAll(nodes=>nodes.map(n=>Number(n.dataset.mechanicRow)).sort((a,b)=>a-b));
    const expectIds=async(ids)=>{
      try { await waitFor(async()=>JSON.stringify(await rowIds())===JSON.stringify(ids)); }
      catch { throw Error(JSON.stringify({expected:ids,actual:await rowIds(),errors,selection:await page.evaluate(async()=>{
        const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
        return {factory:runtime.selectedTarget?.factory,scopes:runtime.document.projects[0].scopes.map(f=>({id:f.id,count:f.mechanics.length}))};
      })})); }
    };
    async function choose(side,name){
      await panel.getByRole('button',{name:`选择${side}对象`,exact:true}).click();
      await panel.getByRole('textbox',{name:'搜索筛选对象'}).fill(name);
      await panel.locator('.flow-option').getByText(name,{exact:true}).click();
    }
    await choose('产出','铁板');
    await expectIds([1,2,4,96]);
    assert.equal(await panel.getByLabel('产出品质').inputValue(),'*');
    assert.equal(await page.locator('.mech-group').count(),1,'only matching recipe variants are merged');
    assert.equal(await page.locator('.mech-group [data-mechanic-row]').count(),2);
    await panel.getByLabel('产出品质').selectOption('rare');
    await expectIds([2,4]);
    await choose('消耗','水');
    await expectIds([2]);
    await panel.getByLabel('产出品质').selectOption('*');
    await expectIds([1,2,96]);
    await panel.getByLabel('消耗温度').selectOption('[-0.25,15]');
    await expectIds([2]);
    await panel.getByLabel('消耗温度').selectOption('[0,15]');
    await expectIds([1]);
    await panel.getByLabel('消耗温度').selectOption('[15,100]');
    await expectIds([96]);
    // HeatAt's scalar temperature already identifies the heat grade. It must
    // never become an undefined pair of selectable fluid endpoints.
    await panel.getByRole('button',{name:'选择消耗对象',exact:true}).click();
    await panel.locator('.flow-option [data-flow-kind="HeatAt"]').click();
    await expectIds([4]);
    assert.equal(await panel.getByLabel('消耗温度').count(),0);
    await panel.getByRole('button',{name:'清除消耗筛选',exact:true}).click();
    await expectIds([1,2,4,96]);
    await page.getByRole('button',{name:'更多机制操作',exact:true}).click();
    await page.getByRole('button',{name:'配方合并',exact:false}).click();
    await page.locator('.menu-catcher').click({position:{x:2,y:2}});
    assert.equal(await page.locator('.mech-group').count(),0);
    await expectIds([1,2,4,96]);
    await page.getByRole('button',{name:'筛选 · 已启用',exact:true}).click();
    assert.equal(await panel.getByRole('button',{name:'选择产出对象'}).count(),0);
    assert.ok((await panel.textContent()).includes('显示 4 / 96'));
    await page.getByRole('button',{name:'筛选 · 已启用',exact:true}).click();
    await panel.getByLabel('产出品质').selectOption('legendary');
    await expectIds([96]);
    await page.evaluate(async()=>{
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      window.__changed96=true;
      window.__layoutDocument.projects[0].scopes[0].mechanics.find(e=>e.id===96).mechanic.item.quality='rare';
      await runtime.refresh();
    });
    await expectIds([]);
    await panel.getByLabel('产出品质').selectOption('rare');
    await expectIds([2,4,96]);
    await page.evaluate(async()=>{
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      window.__filterOrbit=true;
      window.__layoutDocument.projects[0].scopes[0].settings.surface='space-platform';
      await runtime.refresh();
    });
    await expectIds([2,4]);
    await waitFor(async()=>!(await panel.textContent()).includes('正在读取'));
    assert.equal(await page.evaluate(()=>window.__layoutCalls.filter(c=>c.command==='dispatch').length),0,'filtering does not edit the factory');
    if(process.env.FILTER_SCREENSHOT)await page.screenshot({path:process.env.FILTER_SCREENSHOT});
    await panel.getByRole('button',{name:'清除筛选',exact:true}).click();
    await expectIds(Array.from({length:96},(_,i)=>i+1));
    assert.equal(await page.getByText('筛选中暂停手动拖拽排序，清除筛选后恢复。').count(),0);
    assert.deepEqual(await rows.evaluateAll(nodes=>nodes.map(n=>Number(n.dataset.mechanicRow))),Array.from({length:96},(_,i)=>i+1),'hidden entries retain original order');
    // Disabled mechanisms still match by their expansion, not solved quantity.
    await choose('产出','铁板');
    await page.evaluate(async()=>{
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      window.__layoutDocument.projects[0].scopes[0].mechanics.find(e=>e.id===2).enabled=false;
      await runtime.refresh();
    });
    await expectIds([1,2,4]);
    await page.setViewportSize({width:800,height:700});
    assert.ok(await panel.evaluate(node=>node.getBoundingClientRect().right<=window.innerWidth),'filter fields wrap within a narrow viewport');
    await page.evaluate(async()=>{
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      const factory=JSON.parse(JSON.stringify(runtime.document.projects[0].scopes[0]));
      factory.id={factory:99}; factory.name='另一个工厂'; factory.mechanics=factory.mechanics.slice(0,2);
      // Switching to an uncached factory recomputes and refreshes the document;
      // keep the mock backend snapshot consistent with the new factory too.
      window.__layoutDocument.projects[0].scopes.push(structuredClone(factory));
      await runtime.refresh();
      await runtime.selectScope({project:1,target:{factory:99}});
    });
    await expectIds([1,2]);
    assert.equal(await panel.getByRole('button',{name:'选择产出对象'}).textContent(),'不限 · 选择对象','new factory starts without inherited criteria');
    await page.evaluate(async()=>{
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      await runtime.selectScope({project:1,target:{factory:2}});
    });
    await expectIds(Array.from({length:96},(_,i)=>i+1));
    assert.deepEqual(errors,[]);
    await page.close();
    await checkCardDiagnostics(browser, url);
    console.log('Mechanism filter DOM passed: lazy/deduplicated cache, retry, offscreen entries, quality/temperature wildcards, AND, grouping, collapsed summary, config/environment invalidation, disabled entries, narrow viewport, factory switch and no document writes.');
}).catch(error=>{console.error(error);process.exitCode=1});

async function checkCardDiagnostics(browser, url) {
  const page = await browser.newPage({viewport:{width:1280,height:900}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 4);
  await page.addInitScript(() => {
    const row = window.__layoutDocument.projects[0].scopes[0].mechanics[0];
    row.enabled = false; // No solve failure to explain this invalid saved configuration.
    const game = window.cards = {revision: 0, row};
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    window.__catalogSource = () => ({installation:game.offline ? null : 3});
    ipc.invoke = async (command, args) => {
      if (command === 'sync_document') {
        const reply = await invoke(command, args);
        return {...reply, revision:game.revision,
          solve_generations:window.__scopeVersions(reply.update.document, game.revision),
          context_generations:game.offline ? [] : [[1, 3]], offline_generations:game.offline ? [[1, 4]] : []};
      }
      if (command !== 'mechanic_preview_batch') return invoke(command, args);
      if (game.offline) throw '项目尚未载入游戏数据';
      const result = args.rows.map(([, id]) => {
        if (id === 4) return {id, flows:null};
        if (id === 3) return null;
        if (id === 2) return {id, flows:[]};
        if (!game.revision) return {id, flows:[], error:'配方不支持已装的品质插件'};
        return {id, flows:[[null, 'Electricity', -500]]};
      });
      if (game.delay && !game.revision) {
        game.retryRows = args.rows;
        await new Promise(resolve => { game.release = resolve; });
      }
      return result;
    };
  });
  await page.goto(url);
  const card = id => page.locator('[data-mechanic-id="' + id + '"]');
  const first = card(1), details = page.locator('.full-flow-list');
  await first.getByText('机制展开失败', {exact:true}).waitFor();
  await card(3).getByText('预览暂不可用', {exact:true}).waitFor();
  await card(2).getByText('单位负荷下的净流量为零', {exact:true}).waitFor();
  await card(4).getByText('当前配置没有展开出生产列', {exact:true}).waitFor();
  assert.equal(await page.locator('.mech-card .no-flow').count(), 0);
  await first.locator('.all-flows').click();
  await details.getByText('配方不支持已装的品质插件', {exact:true}).waitFor();
  assert.equal(await details.locator('h4').count(), 0, 'failed rows must not report zero inputs and outputs');

  await page.evaluate(() => { window.cards.delay = true; });
  await details.getByRole('button', {name:'重新预览'}).click();
  await page.waitForFunction(() => !!window.cards.release);
  assert.deepEqual(await page.evaluate(() => window.cards.retryRows), [[0, 1]]);
  // Another editor repairs the row while the retry still owns the old frame.
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.cards.row.mechanic.modules.modules = [];
    window.cards.revision++;
    await runtime.refresh();
  });
  await first.locator('.flow-chip').first().waitFor();
  await page.evaluate(() => {
    window.cards.release();
    return new Promise(requestAnimationFrame);
  });
  assert.equal(await first.locator('.flow-chip').count(), 1);
  assert.equal(await page.getByText('配方不支持已装的品质插件', {exact:true}).count(), 0);
  await page.keyboard.press('Escape');
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.cards.offline = true;
    await runtime.refresh();
  });
  await first.getByText('预览暂不可用', {exact:true}).waitFor();
  await first.locator('.all-flows').click();
  await details.getByText('项目尚未载入游戏数据', {exact:true}).waitFor();
  assert.equal(await page.getByText('机制展开失败', {exact:true}).count(), 0);
  assert.equal(await page.evaluate(() => window.__layoutCalls.some(c => c.command === 'dispatch')), false);
  assert.deepEqual(errors, []);
}
