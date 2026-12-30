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
  const usage = {id:1,column:{mechanic:{type:'recipe', recipe:item('iron-plate'), machine:item('assembler'),
    modules:{modules:[],beacons:[]},fuel:null}}, amount:2};
  const recipe = {id:1, recipe:item('iron-plate'), machine:item('assembler'), location:null, fuel:null,
    modules:{modules:[],beacons:[]}, amount:0, cost:1, inputs:2, outputs:2, budget_cost:0, burden:3,
    reduced_cost:1,loss:1/3,status:'loss',terms:[{resource,price:1,amount:-2}]};
  const point = {x:2,y:4,cost:2,exchange:null,mechanics:[usage],supplies:[{resource,amount:2,cost:2}],limits:[],binding:[resource]};
  const inspections = [
    {id:'community:water',title:'回收水利用',facts:[{label:'水量差',value:-1.25,unit:'m³/s'}],notes:['按稳态计量']},
    {id:'example:site',title:'场地核查',facts:[{label:'限用地块',value:0,unit:'格'}],
      notes:['请核对 <strong>厂址</strong>', 'x'.repeat(120)]},
  ];
  const common = {revision:1,solver:'highs',strict_source:true,strict_sink:false,variables:3,constraints:2};
  return {
    prices:{...common,result:{'recipe-loss':{
      cost:1,dual_cost:1,target_prices:[{price:1,constant:1,terms:[{resource,coefficient:1}]}],
      budgets:[],prices:[{resource,price:2}],max_complementarity:0,max_dual_violation:0,
      recipes:[recipe,{...recipe,id:2,recipe:item('iron-gear-wheel'),status:'unpriced',loss:null},
        {...recipe,id:3, machine:item('assembler-2'), loss:0.4, reduced_cost:1.2}],
    }}},
    quotes:{...common,planning_notices:['机型候选已截断。例如 iron-gear-wheel 选取 1/4，未选 assembler-2'],result:{'recipe-loss':{
      quotes:true,cost:1,dual_cost:1,target_prices:[],budgets:[],prices:[],
      max_complementarity:0,max_dual_violation:0,
      recipes:[{...recipe,id:4,status:'opportunity',reduced_cost:-1,loss:-1/3},
        {...recipe,id:5,recipe:item('exotic-gear'),status:'missing-price',reduced_cost:null,loss:null,
          terms:[{resource,amount:-1,price:null,missing:true}]}],
    }}},
    frontier:{...common,result:{frontier:{
      points:[{...point,inspections},{...point,x:4,y:2,cost:4,exchange:1,mechanics:[],supplies:[]}],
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
    window.budgetWrites=[];
    window.budgetGuards=[];
    const doc = window.__layoutDocument;
    const project = doc.projects[0];
    const factory = project.factories[0];
    if (data.real) {
      factory.external_inputs=[{id:111,flow:{Entity:{id:"iron-ore",quality:"normal"}},penalty:1}];
    }
    // The test document, notifications and reports share one local revision
    // clock. A held report keeps the revision at which its request began.
    let revision = 1, generation = 1;
    const advance = () => generation = ++revision;
    const committed = () => ({revision:advance(),changed:true,created:{},commands:[],history:{can_undo:true,can_redo:false}});
    window.silentLimit = max => { factory.budgets[0].max = max; advance(); };
    window.changeDisplay = () => { factory.inspection_settings = {'demo.groups@1':'false'}; revision++; };
    ipc.invoke = async (cmd,args={}) => {
      if (cmd === 'sync_document') return { ...await base(cmd, args), revision,
        solve_generations: window.__scopeVersions(doc, generation),
        inspection_catalog:[{field:'demo.groups@1', label:'显示分组', default_json:'true',editor:'toggle'}] };
      if (cmd === 'plugin:event|listen' && args.event === 'document-changed') {
        window.moveSibling = insert => {
          // Undo restores another factory before the selected owner, redo
          // removes it again. The selected solve generation is unchanged.
          if (insert) project.factories.unshift({ ...structuredClone(factory), id:9, name:'另一个工厂',
            mechanics:[], targets:[], external_inputs:[], target_expressions:[],
            budgets:[{metric:'cost',min:null,max:90,penalty:null}] });
          else project.factories.shift();
          callbacks.get(args.handler)({payload:++revision});
        };
        window.externalFactoryEdit = () => {
          factory.targets[0].amount += 1;
          callbacks.get(args.handler)({payload:advance()});
        };
        window.externalBudgetEdit = budgets => {
          factory.budgets = budgets;
          callbacks.get(args.handler)({payload:advance()});
        };
      }
      const setting = cmd === 'dispatch' && window.__projectSetting(args.message)?.['set-value'];
      if (setting?.field === 'ignore_surface_conditions') {
        project.planning.ignore_surface_conditions = setting.value;
        return committed();
      }
      if (cmd === 'dispatch' && args.message.action.action?.['set-budgets']) {
        if (args.message.scope !== 'edit' || args.message.action.target.factory !== factory.id)
          throw Error('budget edit targeted a different owner');
        const request = structuredClone(args.message.action.action['set-budgets']);
        window.budgetWrites.push(request);
        window.budgetGuards.push(args.expected);
        if (window.holdBudgetSave) {
          window.holdBudgetSave=false;
          await new Promise(resolve => window.resumeBudgetSave=resolve);
        }
        if (JSON.stringify(request.expected) !== JSON.stringify(factory.budgets ?? [])) {
          throw JSON.stringify({code:'stale-budgets',message:'预算已在其他位置更改，请核对新约束'});
        }
        if (window.failBudgetSave) {
          window.failBudgetSave=false;
          throw '暂时无法保存预算';
        }
        factory.budgets = request.budgets;
        return committed();
      }
      if (cmd === 'parse_linear_indicator') {
        const definition=JSON.parse(args.json);
        if(definition.version!==1) throw new Error('不支持的版本');
        if(window.holdImport) await new Promise(resolve => window.resumeImport=resolve);
        return definition;
      }
      if (!['analyze_factory','cancel_analysis','apply_frontier'].includes(cmd)) return base(cmd,args);
      const call = {cmd,args:structuredClone(args)};
      window.analysisCalls.push(call);
      if (cmd === 'cancel_analysis') return;
      if (cmd === 'apply_frontier') {
        if (JSON.stringify(args.expected) !== JSON.stringify(factory.budgets ?? [])) {
          throw JSON.stringify({code:'stale-budgets',message:'预算已在其他位置更改，请核对新约束'});
        }
        factory.budgets=[{metric:'power',min:null,max:2,penalty:null}];
        return committed();
      }
      const captured = revision;
      if (window.holdNext) {
        window.holdNext=false;
        await new Promise(resolve => window.resumeAnalysis=resolve);
      }
      const report = args.request.query === 'recipe-quotes' ? data.quotes
        : args.request.query === 'recipe-loss' ? data.prices : data.frontier;
      call.ticket = report === data.frontier ? crypto.randomUUID() : null;
      return { report:{...report, revision:captured}, frontier_ticket:call.ticket };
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
      await axis.selectOption({label:await axis.locator('optgroup[label="手动外供"] option').textContent()});
      await button('开始分析').click();
      assert.deepEqual(await page.evaluate(() => window.analysisCalls.filter(c=>c.cmd==='analyze_factory').at(-1).args.request.query.frontier.x),
        {supply:{location:null,flow:{Entity:{id:'iron-ore',quality:'normal'}}}});
    } else {
      // Inspection metadata belongs to the selected point. It is inert
      // text, independent of the comparison point and any plugin IDs.
      const inspections = dialog.getByRole('region',{name:'折点 1 的扩展检查'});
      await inspections.getByText('按稳态计量').waitFor();
      assert.equal(await inspections.locator('article').count(),2);
      assert.equal(await inspections.getByText('请核对 <strong>厂址</strong>').count(),1);
      assert.equal(await inspections.getByText('community:water').count(),1);
      assert.deepEqual(await inspections.locator('dt').allTextContents(),['水量差','限用地块']);
      assert.deepEqual(await inspections.locator('dd').allTextContents(),['-1.25 m³/s','0 格']);
      await page.setViewportSize({width:395,height:840});
      await inspections.scrollIntoViewIfNeeded();
      assert.ok(await inspections.evaluate(el => el.scrollWidth <= el.clientWidth+1));
      await capture('frontier-inspections-narrow');
      await page.setViewportSize({width:1480,height:940});
    }
    await dialog.locator('.dot').nth(1).click();
    if (!process.env.ANALYSIS_REPORTS) {
      assert.equal(await dialog.getByText('community:water').count(),0);
      await dialog.locator('.dot').nth(0).click();
      await dialog.getByText('community:water').waitFor();
      await dialog.locator('.dot').nth(1).click();
    }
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
    if (!process.env.ANALYSIS_REPORTS) {
      assert.equal(await dialog.getByRole('region',{name:'新增候选报价窗口'}).count(),0, 'small quotes keep their original controls');
      assert.match(await dialog.locator('.planning-notice').innerText(), /机型候选已截断.*iron-gear-wheel.*1\/4.*assembler-2/);
    }
    assert.equal(await button('定位机制').count(),0);
    await dialog.getByRole('button',{name:/^缺少影子价/}).click();
    await dialog.locator('.terms span.loss').first().waitFor();
    await capture('quotes');
    await page.evaluate(async () => {
      const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
      window.changeDisplay();
      await runtime.refresh();
      await new Promise(requestAnimationFrame);
    });
    assert.ok(await dialog.locator('.terms span.loss').first().isVisible(), 'display-only edits keep the price comparison');
    await page.evaluate(() => window.externalFactoryEdit());
    await dialog.getByText(/工厂或规划偏好已更改/).waitFor();
    assert.equal(await dialog.locator('button.recipe').count(),0);
    await dialog.getByRole('button',{name:'帕累托前沿'}).click();
    await dialog.getByText(/已验证/).waitFor();
    await dialog.locator('.settings summary').click();
    await button('＋ 添加预算').click();
    await dialog.getByText(/请填写下限或上限/).waitFor();
    assert.equal(await dialog.locator('.plot').count(),0);
    // A partial exponent is reported as an empty number by Chromium.
    // It must not remove an upper limit or silently turn a soft limit hard.
    const lower = dialog.getByLabel('下限',{exact:true});
    await lower.fill('1');
    for (const label of ['上限','超限单价']) {
      const field = dialog.getByLabel(label,{exact:true});
      await field.fill('5');
      await field.press('End');
      await field.press('e');
      assert.ok(await field.evaluate(el => el.validity.badInput));
      await dialog.getByText(/预算或罚值输入不完整/).waitFor();
      assert.ok(await button('仅保存预算并重算').isDisabled());
      assert.ok(await button('开始分析').isDisabled());
      if (label === '上限') {
        await dialog.getByRole('button',{name:'配方亏模度'}).click();
        await dialog.locator('.recipe[aria-pressed=true]').waitFor();
        await dialog.getByRole('button',{name:'帕累托前沿'}).click();
        await dialog.getByText(/已验证/).waitFor();
        await dialog.locator('.settings > summary').click();
        assert.equal(await field.inputValue(),'5','remount keeps the last complete cap');
      }
      await field.press('Control+a');
      await field.press('Backspace');
      assert.ok(await button('仅保存预算并重算').isEnabled());
    }
    await lower.press('End');
    await lower.pressSequentially('e-400');
    assert.ok(await button('仅保存预算并重算').isDisabled());
    await lower.fill('');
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
    assert.deepEqual(calls.at(-1).args,{runId:runs.at(-1).args.runId,frontierTicket:runs.at(-1).ticket,index:1,expected:[]});
    assert.ok(calls.some(c=>c.cmd==='cancel_analysis'));
    // Importing a definition is a preview. Only a saved budget embeds it
    // into the factory, and names cannot silently acquire a different meaning.
    await page.getByRole('button',{name:/^帕累托前沿/}).click();
    await dialog.getByText(/已验证/).waitFor();
    await dialog.locator('.settings > summary').click();
    const metric={version:1,id:'demo:load',label:'冶炼负载',unit:'点',assumptions:['按平均设备数计算'],
      terms:[{location:null,measure:{machine:{id:'assembler',quality:'normal'}},factor:2.5}]};
    const upload=definition => dialog.locator('input[type=file]').setInputFiles({
      name:'metric.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(definition))});
    const damaged = Buffer.from(JSON.stringify({...metric, assumptions:['bad encoding']}));
    damaged[damaged.indexOf('bad encoding')] = 0xff;
    await dialog.locator('input[type=file]').setInputFiles({
      name:'invalid.json',mimeType:'application/json',buffer:damaged});
    await dialog.getByRole('alert').filter({hasText:/UTF-8/}).waitFor();
    assert.equal(await dialog.getByText(/demo:load/).count(),0);
    await upload({...metric,version:2});
    await dialog.getByText(/不支持的版本/).waitFor();
    await upload({...metric,terms:[{...metric.terms[0], location:{kind:'space'}}]});
    await dialog.getByText(/普通工厂的指标不能指定地点/).waitFor();
    await page.evaluate(() => window.holdImport=true);
    await upload(metric);
    await page.waitForFunction(() => !!window.resumeImport);
    assert.ok(await button('重新计算').isDisabled(), 'a pending import must not be discarded by a new run');
    assert.ok(await button('应用此折点…').isDisabled(), 'do not commit while a new axis is loading');
    await page.evaluate(() => window.externalFactoryEdit());
    await dialog.getByText(/工厂或规划偏好已更改/).waitFor();
    await page.evaluate(() => { window.holdImport=false; window.resumeImport(); });
    await button('导入线性指标').waitFor();
    assert.equal(await dialog.getByText('按平均设备数计算').count(),0);
    await upload(metric);
    await dialog.getByText('按平均设备数计算').waitFor();
    assert.match(await dialog.getByLabel('冶炼负载 计算项').inputValue(),/2.5.*设备台数/);
    assert.deepEqual(JSON.parse(await dialog.getByLabel('纵轴指标').inputValue()),{linear:metric});
    assert.match(await dialog.getByLabel('纵轴指标').locator('option:checked').innerText(), /冶炼负载.*demo:load/);
    await upload({...metric,unit:'冲突'});
    await dialog.getByText(/已有同名指标/).waitFor();
    await upload(metric);
    await button('用此指标添加预算').click();
    await dialog.getByLabel('上限',{exact:true}).last().fill('750');
    // A sibling must not reset the draft, discard imported definitions, or
    // replace the original expected budget sent by the save below.
    const guard = await page.evaluate(async () => {
      const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
      return runtime.captureEdit(1);
    });
    for (const insert of [true,false]) {
      const selected = await page.evaluate(async insert => {
        const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
        window.moveSibling(insert);
        await runtime.refresh();
        await new Promise(requestAnimationFrame);
        return [runtime.selectedFactory.id, runtime.selectedProject.factories.length];
      }, insert);
      assert.deepEqual(selected,[2,insert ? 2 : 1]);
      assert.equal(await dialog.getByLabel('上限',{exact:true}).last().inputValue(),'750');
      assert.deepEqual(JSON.parse(await dialog.getByLabel('纵轴指标').inputValue()),{linear:metric});
      assert.equal(await dialog.getByText(/工厂或规划偏好已更改/).count(),0);
    }
    await page.evaluate(() => { window.holdImport=true; window.resumeImport=null; });
    await upload(metric);
    await page.waitForFunction(() => !!window.resumeImport);
    assert.ok(await button('开始分析').isDisabled());
    assert.ok(await button('仅保存预算并重算').isDisabled());
    await page.evaluate(() => { window.holdImport=false; window.resumeImport(); });
    await button('导入线性指标').waitFor();
    await page.setViewportSize({width:620,height:810});
    await capture('linear-narrow');
    assert.ok(await dialog.locator('.workspace').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await button('开始分析').click();
    await dialog.getByText(/已验证/).waitFor();
    const q=await page.evaluate(() => window.analysisCalls.filter(c=>c.cmd==='analyze_factory').at(-1).args.request.query.frontier);
    assert.deepEqual(q.y,{linear:metric});
    assert.deepEqual(q.budgets.at(-1).metric,q.y);
    assert.equal(q.budgets.at(-1).max,750);
    assert.ok(await page.evaluate(() => !window.__layoutDocument.projects[0].factories[0].budgets.some(b=>b.metric.linear)));
    await button('仅保存预算并重算').click();
    await dialog.waitFor({state:'detached'});
    assert.deepEqual(await page.evaluate(() => window.__layoutDocument.projects[0].factories[0].budgets.at(-1)),q.budgets.at(-1));
    assert.deepEqual(await page.evaluate(() => window.budgetWrites[0].expected),
      [{metric:'power',min:null,max:2,penalty:null}], 'send the unedited starting snapshot');
    assert.deepEqual(await page.evaluate(() => window.budgetGuards[0]),guard,'do not refresh a live draft guard');

    // A failed save must not overlook an external edit received while saving.
    await page.setViewportSize({width:1480,height:940});
    await page.getByRole('button',{name:/^帕累托前沿/}).click();
    await dialog.getByText(/已验证/).waitFor();
    await dialog.locator('.settings > summary').click();
    const max = dialog.getByLabel('上限',{exact:true}).last();
    const save = button('仅保存预算并重算');
    const conflict = dialog.getByRole('alert').filter({hasText:'预算已在其他位置更改'});
    assert.equal(await max.inputValue(),'750');
    await max.fill('725');
    await page.evaluate(() => window.holdBudgetSave=true);
    await save.click();
    await page.waitForFunction(() => !!window.resumeBudgetSave);
    assert.ok(await max.isDisabled());
    await page.evaluate(() => {
      const factory=window.__layoutDocument.projects[0].factories[0];
      factory.name='并发编辑';
      factory.budgets=[{metric:'external-cost',min:null,max:12,penalty:null}];
      window.externalFactoryEdit();
    });
    await dialog.getByText('并发编辑',{exact:true}).waitFor();
    await page.evaluate(() => window.resumeBudgetSave());
    await conflict.waitFor();
    assert.equal(await conflict.textContent(),'预算已在其他位置更改，请核对新约束');
    assert.equal(await max.inputValue(),'12');
    assert.equal(await save.count(),0,'stale draft is no longer offered for retry');
    assert.deepEqual(await page.evaluate(() => window.budgetWrites[1].expected),q.budgets);

    // Even a missing document-changed event should not allow the old draft
    // to overwrite somebody else's limits on a second click.
    await max.fill('11');
    await page.evaluate(() => window.silentLimit(9));
    await save.click();
    await conflict.waitFor();
    assert.equal(await max.inputValue(),'9');
    assert.equal(await save.count(),0);
    assert.equal(await page.evaluate(() => window.budgetWrites[2].expected[0].max),12);

    // A transient failure with no concurrent changes keeps the draft editable.
    await max.fill('8');
    await page.evaluate(() => window.failBudgetSave=true);
    await save.click();
    await dialog.getByRole('alert').filter({hasText:'暂时无法保存预算'}).waitFor();
    assert.equal(await max.inputValue(),'8');
    await save.click();
    await dialog.waitFor({state:'detached'});
    assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].factories[0].budgets[0].max),8);
    assert.equal(await page.evaluate(() => window.budgetWrites.at(-1).expected[0].max),9);

    // The draft can already be stale when the server starts a new analysis.
    // Its preview token is valid, but applying it must not replace newer caps.
    await page.getByRole('button',{name:/^帕累托前沿/}).click();
    await dialog.getByText(/已验证/).waitFor();
    await dialog.locator('.settings > summary').click();
    assert.equal(await max.inputValue(),'8');
    await max.fill('6');
    await page.evaluate(() => window.silentLimit(7));
    await button('开始分析').click();
    await dialog.getByText(/已验证/).waitFor();
    await button('应用此折点…').click();
    await button('确认应用并重算').click();
    await conflict.waitFor();
    assert.equal(await page.evaluate(() => window.analysisCalls.filter(c=>c.cmd==='apply_frontier').at(-1).args.expected[0].max),8);
    assert.equal(await max.inputValue(),'7');
    assert.equal(await save.count(),0);
    assert.equal(await dialog.locator('.plot').count(),0);
    assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].factories[0].budgets[0].max),7);

    // Only the weight changes. A cached ID alone must not make the old
    // report reusable, retain the old option, or mark the new draft dirty.
    const limit = dialog.getByLabel('预算 2 指标');
    await page.evaluate(rows => window.externalBudgetEdit(rows), q.budgets);
    await limit.waitFor();
    assert.equal(JSON.parse(await limit.inputValue()).linear.terms[0].factor,2.5);
    await button('开始分析').click();
    await dialog.getByText(/已验证/).waitFor();
    const changed = structuredClone(q.budgets);
    changed[1].metric.linear.terms[0].factor = 6.25;
    await page.evaluate(rows => window.externalBudgetEdit(rows), changed);
    await dialog.getByText(/工厂或规划偏好已更改/).waitFor();
    assert.equal(await dialog.locator('.plot').count(),0);
    assert.equal(JSON.parse(await limit.inputValue()).linear.terms[0].factor,6.25);
    assert.equal(await save.count(),0);
    await button('开始分析').click();
    await dialog.getByText(/已验证/).waitFor();
    assert.deepEqual(await page.evaluate(() => window.analysisCalls.filter(c=>c.cmd==='analyze_factory').at(-1).args.request.query.frontier.budgets),changed);

    // A legacy budget must select the existing inlet. Editing the bound
    // must not rewrite the saved key or the original comparison value.
    const legacy = {metric:{supply:{location:null,flow:'HeatSupply'}},min:null,max:4,penalty:null};
    const grade = {HeatAt:{temperature:500}};
    await page.evaluate(({legacy,grade}) => {
      window.__layoutDocument.projects[0].factories[0].external_inputs = [
        {id:111,flow:'Heat',penalty:0},{id:112,flow:grade,penalty:0},
      ];
      window.externalBudgetEdit([legacy]);
    }, {legacy,grade});
    await limit.waitFor({state:'detached'});
    const selected = dialog.getByLabel('预算 1 指标').locator('optgroup[label="手动外供"] option:checked');
    const heat = await selected.textContent();
    const x = dialog.getByLabel('横轴指标'), y = dialog.getByLabel('纵轴指标');
    assert.equal(await x.locator('optgroup[label="已有约束"]').count(),0);
    await x.selectOption({label:heat});
    await y.selectOption({label:heat});
    assert.ok(await button('开始分析').isDisabled());
    await y.selectOption({label:await y.locator('optgroup[label="手动外供"] option').filter({hasText:'500'}).textContent()});
    await button('开始分析').click();
    await dialog.getByText(/已验证/).waitFor();
    const query = await page.evaluate(() => window.analysisCalls.filter(c=>c.cmd==='analyze_factory').at(-1).args.request.query.frontier);
    assert.deepEqual(query.x,{supply:{location:null,flow:'Heat'}});
    assert.deepEqual(query.y,{supply:{location:null,flow:grade}});
    await max.fill('3');
    await save.click();
    await dialog.waitFor({state:'detached'});
    assert.deepEqual(await page.evaluate(() => window.budgetWrites.at(-1)),
      {expected:[legacy],budgets:[{...legacy,max:3}]});
    assert.deepEqual(errors,[]);
    console.log('Analysis views, surface preference, preview invalidation, cancellation and confirmation passed.');
  } catch (e) {
    await capture('failure');
    console.error((await page.locator('body').innerText()).slice(-700));
    throw e;
  }
}).catch(e => {console.error(e);process.exitCode=1;});
