const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

function fixtures() {
  const directory = process.env.ANALYSIS_REPORTS;
  if (directory) {
    const read = name => JSON.parse(fs.readFileSync(path.join(directory, name), 'utf8'));
    return {real:true, prices:read('prices-1.json'), frontier:read('frontier.json'), quotes:read('quotes-0.json')};
  }
  const item = id => ({id, quality:'normal'});
  const resource = {location:null, flow:{Item:item('iron-ore')}};
  const usage = {id:1,column:{factory:{type:'recipe', recipe:item('iron-plate'), machine:item('assembler'),
    module_config:{modules:[],beacons:[]},fuel:null}}, amount:2};
  const recipe = {id:1, recipe:item('iron-plate'), machine:item('assembler'), location:null, fuel:null,
    modules:{modules:[],beacons:[]}, amount:0, cost:1, inputs:2, outputs:2, budget_cost:0, burden:3,
    reduced_cost:1,loss:1/3,status:'loss',terms:[{resource,price:1,amount:-2}]};
  const point = {x:2,y:4,cost:2,exchange:null,mechanics:[usage],supplies:[{resource,amount:2,cost:2}],limits:[],binding:[resource]};
  const common = {revision:1,solver:'highs',strict_source:true,strict_sink:false,variables:3,constraints:2};
  return {
    prices:{...common,result:{'recipe-loss':{
      cost:1,dual_cost:1,target_prices:[{price:1,constant:1,terms:[{resource,coefficient:1}]}],
      budgets:[],prices:[{resource,price:2}],max_complementarity:0,max_dual_violation:0,
      recipes:[recipe,{...recipe,id:2,recipe:item('iron-gear-wheel'),status:'unpriced',loss:null},
        {...recipe,id:3, machine:item('assembler-2'), loss:0.4, reduced_cost:1.2}],
    }}},
    quotes:{...common,result:{'recipe-loss':{
      quotes:true,cost:1,dual_cost:1,target_prices:[],budgets:[],prices:[],
      max_complementarity:0,max_dual_violation:0,
      recipes:[{...recipe,id:4,status:'opportunity',reduced_cost:-1,loss:-1/3},
        {...recipe,id:5,recipe:item('exotic-gear'),status:'missing-price',reduced_cost:null,loss:null,
          terms:[{resource,amount:-1,price:null,missing:true}]}],
    }}},
    frontier:{...common,result:{frontier:{
      points:[point,{...point,x:4,y:2,cost:4,exchange:1,mechanics:[],supplies:[]}],
      solves:5,pending:0,budget:48,tolerance:1e-6,
    }}},
  };
}

withBrowser({
  port:Number(process.env.UI_TEST_PORT || 5238),
  preview:process.env.ANALYSIS_PREVIEW === '1',
}, async (browser,url) => {
  const page = await browser.newPage({viewport:{width:1480,height:940}});
  page.setDefaultTimeout(12000);
  const errors=[];
  page.on('pageerror', e => { errors.push(e.message); console.error(e); });
  await seed(page,1);
  await page.addInitScript(data => {
    const ipc = window.__TAURI_INTERNALS__;
    const base = ipc.invoke.bind(ipc);
    const callbacks = new Map();
    const register = ipc.transformCallback.bind(ipc);
    ipc.transformCallback = (callback, ...args) => {
      const id=register(callback,...args);
      callbacks.set(id,callback);
      return id;
    };
    window.analysisCalls=[];
    const doc = window.__layoutDocument;
    const project = doc.projects[0];
    const factory = project.factories[0];
    if (data.real) {
      factory.external_inputs=[{id:111,flow:{Entity:{id:"iron-ore",quality:"normal"}},penalty:1}];
    }
    const result = {revision:2,changed:true,created:{},commands:[],history:{can_undo:true,can_redo:false}};
    ipc.invoke = async (cmd,args={}) => {
      if (cmd === 'plugin:event|listen' && args.event === 'document-changed') {
        window.externalFactoryEdit = () => {
          factory.targets[0].amount += 1;
          callbacks.get(args.handler)({payload:4});
        };
      }
      if (cmd === 'dispatch' && args.message.action.action?.planning?.['set-ignore-surface-conditions']) {
        project.planning.ignore_surface_conditions = args.message.action.action.planning['set-ignore-surface-conditions'].ignore;
        return result;
      }
      if (cmd === 'dispatch' && args.message.action.action?.['set-budgets']) {
        factory.budgets = args.message.action.action['set-budgets'].budgets;
        return result;
      }
      if (!['analyze_factory','cancel_analysis','apply_frontier'].includes(cmd)) return base(cmd,args);
      window.analysisCalls.push({cmd,args:structuredClone(args)});
      if (cmd === 'cancel_analysis') return;
      if (cmd === 'apply_frontier') { factory.budgets=[{metric:'power',min:null,max:2,penalty:null}]; return result; }
      if (window.holdNext) {
        window.holdNext=false;
        await new Promise(resolve => window.resumeAnalysis=resolve);
      }
      if (args.request.query === 'recipe-quotes') return data.quotes;
      return args.request.query === 'recipe-loss' ? data.prices : data.frontier;
    };
  },fixtures());
  // A cold Vite start can compile the entire app before mounting the first
  // card. Keep the short interaction timeout for the analysis itself.
  await page.goto(url, {timeout:90_000});
  const capture = async title => {
    if (process.env.ANALYSIS_SCREENSHOTS) {
      await page.screenshot({path:path.join(process.env.ANALYSIS_SCREENSHOTS, title+'.png')});
    }
  };
  const button = name => page.getByRole('button',{name,exact:true});
  const dialog = page.getByRole('dialog',{name:'工厂优化分析'});
  try {
    await page.locator('.mech-card').first().waitFor({timeout:90_000});
    await button('更多机制操作').click();
    await page.getByLabel('忽略表面条件',{exact:true}).check();
    await page.keyboard.press('Escape');
    await button('帕累托前沿').click();
    await dialog.getByText(/已验证/).waitFor();
    await dialog.getByText(/已开启“忽略表面条件”/).waitFor();
    if (process.env.ANALYSIS_REPORTS) {
      const axis = dialog.getByLabel('横轴指标');
      await axis.selectOption({value:JSON.stringify({supply:{location:null,flow:{Entity:{id:"iron-ore",quality:"normal"}}}})});
      await button('开始分析').click();
    }
    await dialog.locator('.dot').nth(1).click();
    await dialog.getByRole('button',{name:/^外供 /}).click();
    await capture('frontier');
    assert.equal(await page.evaluate(() => window.analysisCalls.filter(c=>c.cmd==='apply_frontier').length),0);
    await dialog.getByRole('button',{name:'配方亏模度'}).click();
    await dialog.locator('.recipe[aria-pressed=true]').waitFor();
    await capture('prices');
    await dialog.getByLabel('搜索定价结果').fill('iron-plate');
    await dialog.getByRole('button',{name:/比较同配方的/}).click();
    const variantNames = await dialog.locator('button.recipe .truncate').evaluateAll(rows => rows.map(r=>r.title));
    assert.equal(new Set(variantNames).size,1);
    assert.ok(variantNames.length>=2);
    await dialog.getByRole('button',{name:/^每配方最优/}).click();
    await dialog.getByRole('button',{name:/^无可比价/}).click();
    assert.match(await dialog.locator('.recipe[aria-pressed=true]').textContent(),/无可比价/);
    await dialog.getByRole('button',{name:/^全部配置/}).click();
    await dialog.getByLabel('搜索定价结果').fill('iron-plate');
    await dialog.locator('.recipe[aria-pressed=true]').waitFor();
    await dialog.getByRole('button',{name:/^影子价格/}).click();
    await dialog.getByText('目标的边际成本').waitFor();
    await page.setViewportSize({width:620,height:810});
    await capture('prices-narrow');
    assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth+1));
    await page.setViewportSize({width:1480,height:940});
    await dialog.getByLabel('机制范围').selectOption('quotes');
    await button('开始分析').click();
    await dialog.getByRole('button',{name:/^缺少影子价/}).waitFor();
    assert.equal(await button('定位机制').count(),0);
    await dialog.getByRole('button',{name:/^缺少影子价/}).click();
    await dialog.locator('.terms span.loss').first().waitFor();
    await capture('quotes');
    await page.evaluate(() => window.externalFactoryEdit());
    await dialog.getByText(/工厂或规划偏好已更改/).waitFor();
    assert.equal(await dialog.locator('button.recipe').count(),0);
    await dialog.getByRole('button',{name:'帕累托前沿'}).click();
    await dialog.getByText(/已验证/).waitFor();
    await dialog.locator('.settings summary').click();
    await button('＋ 添加预算').click();
    await dialog.getByText(/请填写下限或上限/).waitFor();
    assert.equal(await dialog.locator('.plot').count(),0);
    await dialog.getByLabel('上限',{exact:true}).fill('600');
    await page.evaluate(() => window.holdNext=true);
    await button('开始分析').click();
    await button('取消计算').click();
    await page.evaluate(() => window.resumeAnalysis());
    await dialog.getByText(/已取消/).waitFor();
    await dialog.getByRole('button',{name:/删除预算/}).click();
    await button('开始分析').click();
    await dialog.locator('.dot').nth(1).click();
    await button('应用此折点…').click();
    await button('确认应用并重算').click();
    await dialog.waitFor({state:'detached'});
    const calls=await page.evaluate(() => window.analysisCalls);
    assert.deepEqual(calls.find(c=>c.cmd==='analyze_factory').args.request.scope,{factory:2});
    const runs=calls.filter(c=>c.cmd==='analyze_factory');
    assert.equal(runs.find(c=>c.args.request.query==='recipe-quotes').args.request.candidates,false);
    assert.equal(runs.at(-2).args.request.query.frontier.budgets[0].max,600);
    assert.equal(runs.at(-1).args.request.query.frontier.budgets.length,0);
    assert.equal(calls.at(-1).cmd,'apply_frontier');
    assert.deepEqual(calls.at(-1).args,{runId:runs.at(-1).args.runId,index:1});
    assert.ok(calls.some(c=>c.cmd==='cancel_analysis'));
    assert.deepEqual(errors,[]);
    console.log('Analysis views, surface preference, preview invalidation, cancellation and confirmation passed.');
  } catch (e) {
    await capture('failure');
    console.error((await page.locator('body').innerText()).slice(-700));
    throw e;
  }
}).catch(e => {console.error(e);process.exitCode=1;});
