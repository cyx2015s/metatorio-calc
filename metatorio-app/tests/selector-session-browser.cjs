const { withBrowser } = require('./browser-harness.cjs');
// Real Svelte lifecycle test with mocked IPC. Programmatic background clicks
// deliberately replace an open request to exercise the keyed session contract.
const { seed, waitFor } = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: Number(process.env.UI_TEST_PORT || 5200) }, async (browser, url) => {
    const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
    const errors = [];
    page.on('pageerror', error => errors.push(String(error)));
    await seed(page, 16);
    await page.addInitScript(() => {
      window.__layoutDocument.projects[0].factories[0].targets = [
        {id: 1, flow: {Item: {id: 'iron-plate', quality: 'rare'}}, amount: 1},
        {id: 2, flow: {Item: {id: 'steel-plate', quality: 'normal'}}, amount: 2},
        {id: 3, flow: {Fluid: {name: 'steam', temperature: [165, 500]}}, amount: 3},
      ];
    });
    await page.goto(url);
    const targets = page.locator('.row-item').filter({has: page.locator('.flow-name')});
    await targets.first().waitFor();
    const modal = page.locator('.backdrop [aria-modal="true"]');
    const search = () => modal.getByRole('textbox', {name: '搜索原型'});
    const replaceRequest = locator => locator.evaluate(node => node.click());
    const selectedName = async () => modal.locator('.sg-items > button.active').getAttribute('aria-label');

    await targets.nth(0).locator('.hover-icon').click();
    await modal.waitFor();
    assert.equal(await modal.locator('.kind-tabs .active').textContent(), '物品');
    assert.equal(await modal.locator('.q-chip.active .q-name').textContent(), '稀有');
    assert.equal(await selectedName(), '铁板');
    await modal.getByTitle('选择实体类流').click();
    await modal.locator('.q-chip[aria-label="传说"]').click();
    await search().fill('草稿搜索');
    const oldFlowModal = await modal.elementHandle();
    // Refreshing catalog data must preserve the current draft and DOM instance.
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      runtime.catalogIndex = JSON.parse(JSON.stringify(runtime.catalogIndex));
    });
    assert.equal(await oldFlowModal.evaluate(node => node.isConnected), true);
    assert.equal(await search().inputValue(), '草稿搜索');
    assert.equal(await modal.locator('.kind-tabs .active').textContent(), '实体');
    assert.equal(await modal.locator('.q-chip.active .q-name').textContent(), '传说');

    await replaceRequest(targets.nth(1).locator('.hover-icon'));
    await waitFor(async () => !(await oldFlowModal.evaluate(node => node.isConnected)));
    assert.equal(await search().inputValue(), '');
    assert.equal(await modal.locator('.kind-tabs .active').textContent(), '物品');
    assert.equal(await modal.locator('.q-chip.active .q-name').textContent(), '普通');
    assert.equal(await selectedName(), '钢材');
    const secondFlowModal = await modal.elementHandle();
    await replaceRequest(targets.nth(2).locator('.hover-icon'));
    await waitFor(async () => !(await secondFlowModal.evaluate(node => node.isConnected)));
    assert.equal(await modal.locator('.kind-tabs .active').textContent(), '流体');
    assert.equal(await selectedName(), '蒸汽');
    assert.equal(await modal.locator('.q-chip').count(), 0);
    await page.keyboard.press('Escape');
    await targets.nth(0).locator('.hover-icon').click();
    assert.equal(await modal.locator('.q-chip.active .q-name').textContent(), '稀有');
    assert.equal(await selectedName(), '铁板');
    await page.keyboard.press('Escape');

    // Catalog requests have the same lifecycle, including a category change.
    await page.locator('[data-mechanic-id="1"] .primary').click();
    await modal.waitFor();
    assert.equal(await selectedName(), '铁板');
    await modal.locator('.sg-items > button.active').click();
    await modal.locator('.q-chip[aria-label="传说"]').click();
    await search().fill('草稿');
    const oldCatalogModal = await modal.elementHandle();
    await replaceRequest(page.locator('[data-mechanic-id="1"] .machine-button'));
    await waitFor(async () => !(await oldCatalogModal.evaluate(node => node.isConnected)));
    assert.equal(await search().inputValue(), '');
    assert.equal(await modal.locator('.kind-tabs .active').textContent(), '制造机');
    assert.equal(await modal.locator('.q-chip.active .q-name').textContent(), '普通');
    assert.equal(await selectedName(), '组装机 2 型');
    // The same editor policy can be used outside cards. A delayed picker must
    // not open in a different factory; an existing callback retains its target.
    const deviceCatalogs = [
      [1,'machine'],[3,'mining-machine'],[4,'boiler'],[5,'reactor'],
      [6,'solar-panel'],[7,'generator'],[17,'fusion-reactor'],[18,'fusion-generator'],
    ];
    const shared = await page.evaluate(async devices => {
      const {createMechanicActions} = await import('/src/lib/mechanics/actions.ts');
      const {MechanicCommands} = await import('/src/lib/runtime/mechanic-commands.ts');
      const {scopeDocument} = await import('/src/lib/runtime/project-settings.ts');
      const document = structuredClone(window.__layoutDocument), requests = [], messages = [], notices = [];
      const machine = {id:'fusion',quality:'rare'};
      document.projects[0].factories[0].mechanics.push(
        {id:17,enabled:true,mechanic:{type:'fusion-reactor',machine,neighbours:null,fuel:null}},
        {id:18,enabled:true,mechanic:{type:'fusion-generator',machine,input:null}},
      );
      const guard = {session: 'browser', revision: 0, context_generation: 0};
      const owner = {project: 1, target: {factory: 2}};
      let selected = owner.target;
      const host = {
        document, selectedProjectId: owner.project, effectiveContextId: 'test',
        get selectedFactoryId() { return selected.factory ?? null; },
        get selectedUniverseId() { return selected.universe ?? null; },
        captureEdit: project => ({...guard, project}),
        previewRequest: ({project, target}) => ({...guard, project, scope:target}),
        localizedName: (_kind, name) => name,
        mechanicCommands(scope) {
          return new MechanicCommands({
            send: async message => { messages.push(message); },
            getFactory: ({project, target}) => scopeDocument(document.projects.find(p=>p.id===project), target),
          }, scope);
        },
      };
      const actions = createMechanicActions(host, owner, {
        select: request => requests.push(request), notice: text => notices.push(text),
      });
      await actions.pick(15, 'tile');
      await actions.pick(15, 'machine');
      const processPickers = requests.length;
      await actions.pick(16, 'tile');
      const dispose = requests.at(-1);
      selected = {factory: 999};
      await dispose.onSelect('lava', 'normal');
      selected = owner.target;
      const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
      let release, reject, addressed;
      ipc.invoke = (command, args) => {
        if (command !== 'mechanic_options' || args.field?.prototype !== 'machine') return invoke(command, args);
        addressed = args;
        return new Promise((resolve, fail) => { release = resolve; reject = fail; });
      };
      // A device catalog is for display. The World owns the compatible
      // subset, even for an entity with no recipe, modules or resource.
      const choose = async (id, invalidate, failure) => {
        release = undefined;
        const pending = actions.pick(id, 'machine');
        if (!release || addressed.mechanic !== id || addressed.request.scope.factory !== 2 ||
            addressed.request.project !== 1 || addressed.request.revision !== guard.revision ||
            addressed.request.context_generation !== guard.context_generation ||
            addressed.request.session !== guard.session)
          throw Error('missing or unrelated device options for #' + id);
        invalidate?.();
        if (failure) reject(new Error(failure));
        else release({kind:'prototype',role:'machine',names:['allowed-' + id]});
        await pending;
      };
      try {
        for (const id of devices) for (const invalidate of [
          () => { selected = {factory: 999}; },
          () => { selected = {universe: 2}; },
          () => { guard.revision++; },
          () => { guard.context_generation++; }, // Same context ID, new data.
          () => { guard.session += '-reopened'; },
        ]) {
          selected = owner.target;
          await choose(id, invalidate);
        }
        await choose(7, () => { guard.context_generation++; }, 'retired generator options');
        const prior = requests.length;
        for (const id of devices) await choose(id);
        const machines = requests.slice(prior).map(({kind, allowedNames, kinds}) => {
          if (kinds.length !== 1 || kinds[0].kind !== kind || !kinds[0].label)
            throw Error('missing device catalog label: ' + kind);
          return [kind, allowedNames];
        });
        return {processPickers, disposal:dispose.allowedNames, requests:prior, machines, messages, notices};
      } finally {
        ipc.invoke = invoke;
      }
    }, deviceCatalogs.map(([id]) => id));
    assert.equal(shared.processPickers, 0, 'a process has no free-standing tile or machine edit');
    assert.deepEqual(shared.disposal, ['lava']);
    assert.equal(shared.requests, 1, 'a stale asynchronous picker must not open');
    assert.deepEqual(shared.notices, [], 'a retired device query cannot post an error on a new context');
    assert.deepEqual(shared.machines, deviceCatalogs.map(([id, catalog]) => [catalog, ['allowed-' + id]]));
    assert.ok(shared.messages.every(message => message.scope === 'edit' && message.action.project === 1 && message.action.target.factory === 2));
    assert.deepEqual(shared.messages.map(message => message.action.action.mechanic), [
      {mechanic: 16, action: {select:{role:'tile',value:'lava'}}},
    ]);
    await page.keyboard.press('Escape');
    // External input editing uses the same flow tabs and captures the opening scope.
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      const project = window.__layoutDocument.projects[0];
      project.factories[0].external_inputs = [{id: 700, flow: 'Electricity', penalty: 1}];
      project.factories.push({...structuredClone(project.factories[0]), id: 99, name: 'Other factory'});
      await runtime.refresh();
    });
    const inputPanel = page.getByRole('region', {name: '外部输入', exact: true});
    await inputPanel.locator('.rows .flow-ref').first().locator('.hover-icon').click();
    assert.equal(await modal.locator('.kind-tabs .active').textContent(), '电');
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.selectFactory(99);
    });
    await modal.locator('.kind-tabs').getByRole('button', {name: '热', exact: true}).click();
    await modal.getByRole('button', {name: '确定', exact: true}).click();
    await waitFor(async () => page.evaluate(() => window.__layoutCalls.some(c => c.command === 'dispatch' && c.args.message.action?.action?.table?.['external-input']?.['set-flow']?.input === 700)));
    const inputWrite = await page.evaluate(() => window.__layoutCalls.find(c => c.command === 'dispatch' && c.args.message.action?.action?.table?.['external-input']?.['set-flow']?.input === 700).args.message);
    assert.deepEqual(inputWrite, {scope: 'factory', action: {project: 1, factory: 2, action: {table: {'external-input': {'set-flow': {input: 700, flow: 'Heat'}}}}}});
    await inputPanel.getByRole('button', {name: '+ 添加外部输入', exact: true}).click();
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.selectFactory(2);
    });
    await modal.locator('.kind-tabs').getByRole('button', {name: '热', exact: true}).click();
    await modal.getByRole('button', {name: '添加', exact: true}).click();
    await waitFor(async () => page.evaluate(() => window.__layoutCalls.some(c => c.command === 'dispatch' && c.args.message.action?.action?.table?.['external-input']?.add)));
    const inputAdd = await page.evaluate(() => window.__layoutCalls.find(c => c.command === 'dispatch' && c.args.message.action?.action?.table?.['external-input']?.add).args.message);
    assert.deepEqual(inputAdd, {scope: 'factory', action: {project: 1, factory: 99, action: {table: {'external-input': {add: {flow: 'Heat', penalty: 1}}}}}});
    assert.deepEqual(await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      return runtime.selectedProject.factories.map(f => [f.id, f.external_inputs.map(i => i.flow)]);
    }), [[2, ['Heat']], [99, ['Electricity', 'Heat']]], 'each picker writes to its original factory');
    // Full keyboard loop in Selector: Space in search box does not close modal, ArrowDown + Enter confirms selection.
    await page.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      await runtime.selectFactory(2);
    });
    await page.locator('[data-mechanic-id="1"] .primary').click();
    await modal.waitFor();
    await search().focus();
    await page.keyboard.type('iron plate');
    assert.equal(await modal.count(), 1, 'typing Space inside Selector search keeps modal open');
    await search().fill('铁');
    await search().press('ArrowDown');
    await modal.locator('.search-list > button[data-kbd-active="true"]').waitFor();
    const kbdLabel = await modal.locator('.search-list > button[data-kbd-active="true"]').getAttribute('aria-label');
    assert.ok(kbdLabel && kbdLabel.includes('铁'));
    await search().press('Enter');
    await modal.waitFor({state: 'detached'});
    assert.deepEqual(errors, []);
    await page.close();
    await checkInitialChoices(browser, url);
    await checkMechanicEdits(browser, url);
    await checkProcessEdits(browser, url);
    console.log('Selector sessions passed: draft lifecycle, scoped callbacks, keyboard loop, disposal, complete process choices and stale requests.');
}).catch(error => { console.error(error); process.exitCode = 1; });

async function checkInitialChoices(browser, url) {
  const page = await browser.newPage({viewport:{width:1540,height:960}});
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const game = window.first = {requests:[], writes:[]};
    ipc.invoke = async (command,args) => {
      if (command === 'mechanic_options' && args.mechanic?.template) {
        game.requests.push(structuredClone(args));
        if (args.mechanic.template.kind === 'plant' && game.requests.length === 1)
          return {kind:'prototype',role:'item',names:[]};
        await new Promise(resolve => game.release = resolve);
        return {kind:'prototype',role:'item',names:['iron-plate']};
      }
      if (command === 'dispatch' && args.message.action?.action?.['add-mechanic']?.mechanic.kind === 'plant') {
        game.writes.push(structuredClone(args));
        const project = window.__layoutDocument.projects.find(p => p.id === args.message.action.project);
        const owner = project.factories.find(f => f.id === args.message.action.target.factory);
        owner.mechanics.push({id:50, enabled:true, mechanic:{type:'plant', item:{id:'',quality:'normal'}}});
        const edits = window.__layoutEdits;
        edits.publishChange(project,[owner]);
        return {revision:edits.revision,history:edits.history,changed:true,commands:[],created:{mechanics:[50]}};
      }
      return invoke(command,args);
    };
  });
  await page.goto(url);
  await page.locator('.mech-card').first().waitFor();
  const add = page.locator('[data-guide="manual"]');
  const plant = page.locator('.mech-add-menu').getByRole('button',{name:'种植',exact:true});
  const open = async () => { await add.click(); await plant.click(); };
  await open();
  await page.getByText('当前配置下没有可用的物品',{exact:true}).waitFor();
  assert.deepEqual(await page.evaluate(() => first.requests.map(c => [c.mechanic,c.field])),
    [[{template:{kind:'plant'}},{prototype:'item'}]]);
  await open();
  await page.waitForFunction(() => !!first.release);
  await add.click();
  await page.getByLabel('添加空白草稿').check();
  await page.evaluate(() => first.release());
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
  assert.equal(await page.getByRole('dialog',{name:'选择种子'}).count(),0,'a superseded lookup must not steal focus');
  assert.equal(await page.evaluate(() => first.writes.length),0);
  await plant.click();
  await page.waitForFunction(() => first.writes.length === 1);
  const {writes,requests} = await page.evaluate(() => ({writes:first.writes,requests:first.requests}));
  assert.equal(requests.length,2, 'an explicit empty draft needs no catalog query');
  assert.deepEqual(writes[0].message,{scope:'edit',action:{project:1,target:{factory:2},action:{
    'add-mechanic':{mechanic:{kind:'plant'}},
  }}});
  await page.locator('[data-mechanic-id="50"]').waitFor();
  assert.deepEqual(await page.evaluate(async () =>
    (await import('/src/lib/runtime/store.svelte.ts')).runtime.selectedFactory.mechanics.at(-1).mechanic),
    {type:'plant', item:{id:'',quality:'normal'}});
  assert.deepEqual(errors,[]);
  await page.close();
}

async function checkProcessEdits(browser, url) {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 16);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0];
    const row = project.factories[0].mechanics[14];
    const placed = {id:101,enabled:true,location:{kind:'planet',name:'fulgora'}, mechanic:structuredClone(row.mechanic)};
    project.universes = [{id:7,name:'外星',external_inputs:[],targets:[],target_expressions:[],
      strict_source:true,strict_sink:false,mechanics:[placed]}];
    const game = window.game = {revision:3, writes:[], reads:[], row, placed};
    const [water,brine,boiler,high,closed] = window.__testProcesses;
    const reply = window.__testProcessReply;
    reply(0,[],[water,brine,boiler],{matched:4});
    reply(0,[],[high],{matched:4,offset:3});
    reply(0,[[0,'water'],[1,'boiler'],[2,'rare']],[boiler]);
    reply(0,[[0,'brine'],[1,'boiler'],[2,'rare']],[]);
    reply(0,[[0,'brine'],[1,'assembling-machine-2'],[2,'rare']],[brine]);
    reply(0,[[0,'water'],[1,'assembling-machine-2'],[2,'legendary']],[high],{focus:true});
    reply(null,[],[closed],{search:'external 回收'});
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    ipc.invoke = async (command,args) => {
      if (command === 'sync_document') return {...await invoke(command,args), revision:game.revision, context_generations:[[1,20]]};
      if (command === 'process_page' && args.query.search === game.delaySearch) {
        const result = await invoke(command,args);
        await new Promise(resolve => { game.releasePage = resolve; });
        return result;
      }
      if (command === 'preview_template') {
        game.trial = structuredClone(args);
        return {configuration:{type:'process',machine:{id:'sorter',quality:'normal'}},controls:null,
          site:null,expansion:{flows:[[args.location,'Electricity',-500000]]},returns:[]};
      }
      if (command === 'process_preview') {
        game.reads.push(structuredClone(args));
        const key = args.process;
        const mode = window.__testProcess(key);
        if (!mode) throw Error('no such operating point');
        const plate = {Item:{id:'iron-plate',quality:'rare'}};
        const water = {Fluid:{name:'water',temperature:[15,15]}};
        const site = args.location
          ? {planet:args.location.name, surface:null, heating_watts:0, missing_tile:'deepwater',
            machine_allowed:true, ignore_surface_conditions:true}
          : {planet:'aquilo', surface:null, heating_watts:1500, missing_tile:null,
            machine_allowed:false, ignore_surface_conditions:false};
        const result = {site,machine:mode.machine,net:[[plate,-1],['Electricity',-25]],
          returns:key.id === 'cycle' ? [[plate,-20,19],[water,-2,2]] : []};
        if (game.hold) {
          const pending = game.hold;
          game.hold = null;
          await pending;
        }
        return result;
      }
      if (command !== 'dispatch') return invoke(command,args);
      const {expected,message} = args;
      game.writes.push({expected,message});
      if (expected?.revision !== game.revision) throw {code:'stale-edit',message:'文档已更新'};
      const {action, target} = message.action;
      const edit = action.mechanic, add = action['add-mechanic'];
      const choice = edit?.action.select ?? add?.mechanic.fields?.[0]?.select;
      if (message.scope !== 'edit' || message.action.project !== project.id || choice?.role !== 'process')
        throw Error('unexpected process action');
      const key = choice.value;
      const mode = window.__testProcess(key);
      if (!mode) throw Error('not a complete catalog choice');
      const mechanic = {type:'process',process:{...key},machine:{...mode.machine}};
      const owner = 'factory' in target ? project.factories.find(f => f.id === target.factory)
        : project.universes.find(u => u.id === target.universe);
      const created = {mechanics:[]};
      if (edit) owner.mechanics.find(entry => entry.id === edit.mechanic).mechanic = mechanic;
      else {
        owner.mechanics.push({id:102, enabled:true, location:add.location, mechanic});
        created.mechanics.push(102);
      }
      return {revision:++game.revision,changed:true,commands:[],created,history:{}};
    };
  });
  await page.goto(url);
  const card = id => page.locator('[data-mechanic-id="'+id+'"]');
  const caption = (id, text) => waitFor(async () => (await card(id).getAttribute('aria-label'))?.includes(text));
  const dialog = page.getByRole('dialog',{name:'选择生产方式'});
  const open = async (id, bound = true) => {
    await card(id).getByRole('button',{name:'更换生产方式'}).click();
    if (bound) await dialog.getByRole('button',{name:'同一来源'}).waitFor();
  };
  const choices = page.locator('.picker .choice');
  const shown = n => waitFor(async () => await choices.count() === n);
  const writes = () => page.evaluate(() => window.game.writes);
  const committed = n => page.waitForFunction(n => game.writes.length >= n && !game.runtime.busy,n);
  const guard = revision => ({session:'browser',project:1,revision,context_generation:20});
  await card(15).waitFor();
  await page.evaluate(async () => { game.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  await caption(15,'循环抽取 · 湖面');
  assert.equal(await card(15).locator('.machine-button').count(), 0);
  await open(15);
  assert.equal(await dialog.getByLabel('品质').inputValue(),'rare');
  const initial = await page.evaluate(() => window.__layoutCalls.find(c => c.command === 'process_page').args);
  assert.deepEqual(initial.pin, {context_id:'test',session:'browser',stamp:{installation:1,locale:0}});
  assert.deepEqual(initial.query.focus, {machine:{id:'assembling-machine-2',quality:'rare'},
    process:{provider:'field/test',revision:3,id:'{"serial":9007199254740992}'}});
  const point = page.getByRole('region',{name:'单台额定工作点'});
  const inspect = page.locator('.picker').getByRole('button',{name:'查看',exact:true});
  const reads = () => page.evaluate(() => game.reads);
  assert.deepEqual(await reads(), [], 'opening a menu does not read physics for every choice');
  await inspect.focus();
  await page.keyboard.press('Enter');
  await point.getByText('-25 W',{exact:true}).waitFor();
  assert.match(await point.textContent(), /aquilo.*不满足设备.*手工可试算.*每台还需供暖\s*1500 W/s);
  assert.deepEqual(await reads(), [{request:{...guard(3),scope:{factory:2}},location:null,
    process:{provider:'field/test',revision:3,id:'{"serial":9007199254740992}'}}]);
  await dialog.getByLabel('设备').selectOption('boiler');
  await point.waitFor({state:'detached'});
  await choices.filter({hasText:'锅炉 · 稀有'}).waitFor();
  await dialog.getByLabel('地格').selectOption({label:'盐湖'});
  await dialog.getByRole('button',{name:'保留地格并清除其他条件'}).waitFor();
  assert.equal(await choices.count(),0,'incompatible sets have no submission button');
  await dialog.getByLabel('设备').selectOption('assembling-machine-2');
  assert.equal((await writes()).length,0,'filtering never creates a partially valid process');
  await choices.filter({hasText:'盐湖'}).click();
  await committed(1);
  assert.deepEqual((await writes())[0],{expected:guard(3),message:{scope:'edit',action:{
    project:1,target:{factory:2},action:{mechanic:{mechanic:15,action:{
      select:{role:'process',value:{provider:'field/test',revision:3,id:'{"serial":9007199254740993}'}},
    }}},
  }}});
  await caption(15,'循环抽取 · 盐湖');
  await page.evaluate(async () => {
    game.row.mechanic.machine.quality = 'normal';
    game.revision++;
    await game.runtime.refresh();
  });
  await open(15,false);
  await dialog.getByRole('alert').filter({hasText:/不匹配.*9007199254740993/}).waitFor();
  await page.keyboard.press('Escape');
  await page.evaluate(() => {
    game.catalog = game.runtime.catalogIndex;
    game.modes = window.__testProcesses;
    window.__testProcesses = [];
    game.runtime.catalogIndex = {...game.catalog,process_menu:{count:0,machines:[],sources:[],axes:[]}};
  });
  await open(15,false);
  await dialog.getByRole('alert').filter({hasText:/不提供.*9007199254740993/}).waitFor();
  assert.equal(await dialog.locator('.choice').count(),0);
  await page.keyboard.press('Escape');
  const add = page.locator('[data-guide="manual"]');
  const chooseProcess = page.getByRole('button',{name:/^生产方式 ·/});
  await add.click();
  assert.equal(await chooseProcess.count(),0);
  await page.keyboard.press('Escape');

  // A missing provider cannot offer partial edits, but its saved row can
  // still be replaced without deleting it. Reopening ⋯ dismisses the panel.
  const replacement = page.getByRole('dialog',{name:'更换机制类型'});
  const more = id => card(id).getByRole('button',{name:/更多机制操作/});
  const change = page.getByRole('menuitem',{name:/更换类型/});
  async function replaceRow(id) {
    await more(id).click();
    await change.click();
    await replacement.waitFor();
  }
  await replaceRow(15);
  assert.equal(await chooseProcess.count(),0);
  assert.equal(await replacement.getByRole('button',{name:'轨道投送'}).count(),0);
  assert.equal(await replacement.getByRole('button',{name:'配方',exact:true}).isEnabled(),true);
  await more(15).click();
  await change.waitFor();
  await replacement.waitFor({state:'detached'});
  await change.click();
  await replacement.waitFor();
  await page.keyboard.press('Escape');
  await replacement.waitFor({state:'detached'});
  assert.equal((await writes()).length,1);
  await page.evaluate(async () => {
    window.__testProcesses = game.modes;
    game.runtime.catalogIndex = {...game.catalog, entries: [...game.catalog.entries,
      ...['nauvis', 'fulgora'].map(name => ({kind:'planet', name, localized_name:name, categories:[]}))
    ]};
    await game.runtime.selectUniverse(7);
    game.runtime.selectUniverseLocation({entries:{kind:'planet',name:'fulgora'}});
  });
  await add.click();
  await chooseProcess.waitFor();
  const blank = page.getByLabel('添加空白草稿');
  await blank.check();
  assert.equal(await chooseProcess.count(),0,'provider modes cannot be added as empty drafts');
  await blank.uncheck();
  await chooseProcess.waitFor();
  await page.keyboard.press('Escape');
  await open(101);
  await dialog.getByLabel('品质').selectOption('legendary');
  await choices.filter({hasText:'传说'}).click();
  await committed(2);
  assert.deepEqual((await writes())[1],{expected:guard(5),message:{scope:'edit',action:{
    project:1,target:{universe:7},action:{mechanic:{mechanic:101,action:{
      select:{role:'process',value:{provider:'field/test',revision:3,id:'high'}},
    }}},
  }}});
  await add.click();
  await chooseProcess.click();
  await page.getByRole('searchbox',{name:'搜索生产方式'}).fill('external 回收');
  await choices.filter({hasText:'循环回收'}).waitFor();
  await shown(1);
  await inspect.click();
  await point.getByText('-1/s',{exact:true}).waitFor();
  assert.match(await point.textContent(), /fulgora.*缺少地格 deepwater.*已放宽地表条件/s);
  assert.doesNotMatch(await point.textContent(), /供暖/);
  assert.deepEqual((await reads()).at(-1), {request:{...guard(6),scope:{universe:7}},
    location:{kind:'planet',name:'fulgora'},
    process:{provider:'external',revision:4,id:'closed'}});
  assert.equal((await writes()).length,2,'a preview does not add a row');
  await page.evaluate(() => game.runtime.selectUniverseLocation({entries:{kind:'space'}}));
  await page.locator('.picker').waitFor({state:'detached'});
  assert.equal((await writes()).length, 2, 'changing the site cancels an uncommitted operating point');
  await page.evaluate(() => game.runtime.selectUniverseLocation({entries:{kind:'planet',name:'fulgora'}}));
  await add.click();
  await chooseProcess.click();
  await page.getByRole('searchbox',{name:'搜索生产方式'}).fill('external 回收');
  await shown(1);
  await choices.filter({hasText:'循环回收'}).click();
  await committed(3);
  assert.deepEqual(await page.evaluate(() => game.runtime.selectedUniverse.mechanics.map(row => row.mechanic.process.id)),
    ['high', 'closed']);
  assert.deepEqual((await writes())[2],{expected:guard(6),message:{scope:'edit',action:{
    project:1,target:{universe:7},action:{'add-mechanic':{
      location:{kind:'planet',name:'fulgora'},mechanic:{kind:'process',fields:[{
        select:{role:'process',value:{provider:'external',revision:4,id:'closed'}},
      }]},
    }},
  }}});
  await page.evaluate(() => game.runtime.selectUniverseLocation({entries:{kind:'space'}}));
  await open(101);
  await dialog.getByLabel('品质').selectOption('rare');
  await choices.filter({hasText:'稀有'}).waitFor();
  await inspect.click();
  await point.getByText('-25 W',{exact:true}).waitFor();
  assert.deepEqual((await reads()).at(-1).location, {kind:'planet',name:'fulgora'},
    'editing inspects this row on Fulgora even when a new row would be added in space');
  await page.evaluate(async () => { game.revision++; await game.runtime.refresh(); });
  await dialog.locator('.choice').click();
  await committed(4);
  assert.deepEqual((await writes())[3].expected,guard(7),'a late selection must keep its opening revision');
  assert.equal(await page.evaluate(() => game.placed.mechanic.machine.quality),'legendary');

  // Three valid modes, never a fourth combination inferred by the picker.
  await page.evaluate(() => {
    const option = (id, drive, screen) => ({
      title:'分拣', machine:{id:'sorter',quality:'normal'}, tile:null,
      process:{provider:'script/sorter',revision:3,id},
      facets:[
        {key:'quality',label:'驱动',value:drive,text:drive === 'fast' ? '高速' : '静音'},
        {key:'__proto__',label:'筛网',value:screen,text:screen === 'fine' ? '细筛' : '粗筛'},
      ],
    });
    const fast = option('fast','fast','coarse'), quiet = option('quiet','quiet','coarse');
    const fine = option('quiet-fine','quiet','fine');
    window.__testProcesses.push(fast,quiet,fine);
    const reply = window.__testProcessReply;
    reply(2,[],[fast,quiet,fine]);
    reply(2,[[3,'fast']],[fast]);
    reply(2,[[3,'fast'],[4,'fine']],[]);
    reply(2,[[4,'fine']],[fine]);
    reply(null,[],[fine],{search:'静音 fine'});
    reply(2,[[0,null],[1,'sorter'],[2,'normal'],[3,'quiet'],[4,'fine']],[fine],{focus:true});

    const catalog = game.runtime.catalogIndex;
    const process_menu = structuredClone(catalog.process_menu);
    const axis = window.__testProcessAxis;
    game.extendAxis = ({values},value) => {
      values.entries.push({value,text:null});
      values.matched = values.entries.length;
    };
    process_menu.count += 3;
    process_menu.machines.push(fast.machine);
    process_menu.sources.push({provider:'script/sorter',revision:3,count:3});
    game.extendAxis(process_menu.axes[1],'sorter');
    game.extendAxis(process_menu.axes[2],'normal');
    process_menu.axes.push(
      axis(2,'quality','驱动',null,[['fast','高速'],['quiet','静音']]),
      axis(2,'__proto__','筛网',null,[['coarse','粗筛'],['fine','细筛']]),
    );
    game.runtime.catalogIndex = {...catalog, process_menu};
  });
  await open(101);
  await dialog.getByLabel('来源').selectOption({label:'script/sorter @3'});
  await shown(3);
  await dialog.getByLabel('驱动').selectOption('fast');
  await shown(1);
  await choices.filter({hasText:'高速'}).waitFor();
  await dialog.getByLabel('筛网').selectOption('fine');
  const keepScreen = dialog.getByRole('button',{name:'保留筛网并清除其他条件'});
  await keepScreen.waitFor();
  assert.equal(await choices.count(), 0);
  assert.equal((await writes()).length, 4);
  await keepScreen.click();
  await choices.filter({hasText:'驱动 静音 · 筛网 细筛'}).waitFor();
  await dialog.getByLabel('来源').selectOption({label:'field/test @3'});
  assert.equal(await dialog.getByLabel('筛网').count(), 0);
  const pages = dialog.getByRole('group',{name:'生产方式分页'});
  await pages.getByRole('button',{name:'下一页'}).click();
  await pages.getByText('4–4 / 4').waitFor();
  await shown(1);
  assert.equal(await choices.isDisabled(),true,'the saved row remains selected on a short final page');
  await pages.getByRole('button',{name:'上一页'}).click();
  await shown(3);
  await choices.filter({hasText:'锅炉'}).waitFor();
  await dialog.getByRole('button',{name:'全部组合'}).click();
  await dialog.getByRole('searchbox').fill('静音 fine');
  await shown(1);
  await choices.filter({hasText:'驱动 静音 · 筛网 细筛'}).click();
  await committed(5);
  assert.deepEqual((await writes())[4],{expected:guard(8),message:{scope:'edit',action:{
    project:1,target:{universe:7},action:{mechanic:{mechanic:101,action:{
      select:{role:'process',value:{provider:'script/sorter',revision:3,id:'quiet-fine'}},
    }}},
  }}});
  await caption(101,'驱动 静音 · 筛网 细筛');

  // Same coastal site, caption, equipment, grade, facet text and net rates.
  // Only one needs the 15°C water loop, whose net rate is zero.
  await page.evaluate(() => {
    const mode = (id, value) => ({
      title:'冲压', machine:{id:'press',quality:'normal'}, tile:'coast',
      required_technology:id === 'cycle' ? 'precision' : undefined,
      items:[{id:'iron-plate',quality:'rare'}], fluids:id === 'cycle' ? ['water'] : [],
      process:{provider:'press',revision:3,id},
      facets:[{key:'profile',label:'档位',value,text:'节能'}],
    });
    const catalog = game.runtime.catalogIndex;
    const shore = {...catalog.entries.find(e => e.kind === 'tile' && e.name === 'water'),
      name:'coast',localized_name:'海岸'};
    const process_menu = structuredClone(catalog.process_menu);
    const single = mode('single','eco-a'), cycle = mode('cycle','eco-b');
    window.__testProcesses.push(single,cycle);
    const reply = window.__testProcessReply;
    reply(3,[],[single,cycle]);
    reply(3,[],[single,cycle],{search:'海岸 iron-plate 铁板 rare 稀有'});
    for (const search of ['precision','coast water 水','profile eco-b']) reply(3,[],[cycle],{search});
    process_menu.count += 2;
    process_menu.machines.push(single.machine);
    process_menu.sources.push({provider:'press',revision:3,count:2});
    game.extendAxis(process_menu.axes[0],'coast');
    game.extendAxis(process_menu.axes[1],'press');
    process_menu.axes.push(window.__testProcessAxis(3,'profile','档位',null,[['eco-a','节能'],['eco-b','节能']]));
    game.runtime.catalogIndex = {...catalog, process_menu, entries:[...catalog.entries,shore]};
  });
  const press = async () => {
    await open(101);
    await dialog.getByLabel('来源').selectOption({label:'press @3'});
    await shown(2);
    assert.deepEqual(await dialog.locator('.choice strong').allTextContents(),
      ['冲压 · 档位 节能 · 海岸 · single', '冲压 · 档位 节能 · 海岸 · cycle']);
  };
  const inspectStamp = id => dialog.locator('.mode').filter({has:page.locator('.choice[title="press/'+id+'@3"]')})
    .getByRole('button',{name:'查看',exact:true}).click();
  await press();
  const techSearch = dialog.getByLabel('搜索生产方式');
  await techSearch.fill('precision');
  await shown(1);
  assert.match(await choices.innerText(),/自动发现需要科技 precision/);
  await techSearch.fill('');
  await page.evaluate(() => { game.hold = new Promise(resolve => game.release = resolve); });
  await inspectStamp('single');
  await point.getByText(/正在读取工作点/).waitFor();
  await page.waitForFunction(() => !game.hold);
  // A replaced catalog ends the entire picker session, even with the same keys.
  await page.evaluate(() => { game.runtime.catalogIndex = {...game.runtime.catalogIndex}; });
  await dialog.waitFor({state:'detached'});
  await press();
  await inspectStamp('cycle');
  await point.getByText('输入 20/s · 返还 19/s',{exact:true}).waitFor();
  await page.evaluate(async () => { game.release(); await new Promise(resolve => requestAnimationFrame(resolve)); });
  assert.deepEqual((await reads()).slice(-2).map(call => call.process.id), ['single','cycle']);
  assert.match(await point.textContent(), /输入 2\/s · 返还 2\/s/);
  assert.match(await point.textContent(), /15℃/);
  assert.equal((await writes()).length,5, 'a stale reply cannot change the preview or commit a mode');
  const previewCount = (await reads()).length;
  // A late page from the previous search cannot replace the current result.
  await page.evaluate(() => { game.delaySearch = '海岸 iron-plate 铁板 rare 稀有'; });
  await techSearch.fill('海岸 iron-plate 铁板 rare 稀有');
  await page.waitForFunction(() => !!game.releasePage);
  await techSearch.fill('coast water 水');
  await shown(1);
  await page.evaluate(async () => { game.releasePage(); await new Promise(resolve => requestAnimationFrame(resolve)); });
  assert.equal(await choices.getAttribute('title'),'press/cycle@3');
  assert.equal((await reads()).length,previewCount, 'search never expands the candidate list');
  await techSearch.fill('profile eco-b');
  await shown(1);
  await choices.click();
  await committed(6);
  assert.deepEqual((await writes()).at(-1).message.action.action.mechanic.action,
    {select:{role:'process',value:{provider:'press',revision:3,id:'cycle'}}});
  await caption(101,'冲压 · 档位 节能 · 海岸');
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  const filter = page.getByRole('region',{name:'机制流筛选'});
  async function rowMatches(term,count) {
    await filter.getByLabel('即时搜索机制').fill(term);
    await filter.getByText('显示 '+count+' / 2 个机制',{exact:true}).waitFor();
  }
  await rowMatches('profile eco-a',0);
  await rowMatches('profile eco-b',1);
  await rowMatches('海岸 iron-plate 铁板 rare 稀有',1);
  await rowMatches('coast water 水',1);
  // Replacing the catalog may leave a reference without a translated entry.
  await page.evaluate(() => {
    const catalog = game.runtime.catalogIndex;
    game.runtime.catalogIndex = {...catalog,entries:catalog.entries.filter(e => !(e.kind === 'fluid' && e.name === 'water'))};
  });
  await rowMatches('水',0);
  await rowMatches('water',1);
  await filter.getByLabel('即时搜索机制').clear();
  await card(101).waitFor();
  // The guard belongs to the row menu, not to the later prototype picker
  // or confirmation. The location belongs to the row, not the add button.
  const captured = await page.evaluate(() => game.runtime.captureEdit(1));
  await more(101).click();
  await change.waitFor();
  await page.evaluate(async () => { game.revision++; await game.runtime.refresh(); });
  await change.click();
  assert.equal(await replacement.getByRole('button',{name:'轨道投送'}).isEnabled(),true);
  await chooseProcess.click();
  await replacement.getByRole('searchbox').fill('静音 fine');
  await shown(1);
  await replacement.locator('.choice').click();
  const confirm = page.getByRole('dialog',{name:'确认替换机制'});
  await confirm.getByText(/驱动 静音 · 筛网 细筛/).first().waitFor();
  await confirm.getByText('-500000 W',{exact:true}).waitFor();
  const trial = await page.evaluate(() => game.trial);
  assert.deepEqual(trial.request,{...captured,scope:{universe:7}});
  assert.deepEqual(trial.location,{kind:'planet',name:'fulgora'});
  await confirm.getByRole('button',{name:'确认替换'}).click();
  await committed(7);
  assert.deepEqual((await writes())[6],{expected:captured,message:{scope:'edit',action:{
    project:1,target:{universe:7},action:{'replace-mechanic':{mechanic:101,
      with:{kind:'process',fields:[{select:{role:'process',value:{provider:'script/sorter',revision:3,id:'quiet-fine'}}}]},
    }},
  }}});
  assert.equal(await page.evaluate(() => game.placed.mechanic.process.provider),'press');
  assert.deepEqual(errors,[]);
  await page.close();
}

async function checkMechanicEdits(browser, url) {
  const page = await browser.newPage({viewport: {width: 1600, height: 1000}});
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  await seed(page, 5, true);
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__, invoke = ipc.invoke;
    const game = window.game = {
      revision: 1, writes: [], rows: window.__layoutDocument.projects[0].factories[0].mechanics,
    };
    ipc.invoke = async (command, args) => {
      if (command === 'sync_document') {
        return {...await invoke(command, args), revision: game.revision, context_generations: [[1, 20]]};
      }
      if (command === 'preview_local_edit' && game.reviewNext) {
        game.reviewNext = false;
        game.preview = JSON.parse(JSON.stringify(args));
        return {...await invoke(command, args), issues: ['当前插件无法生效']};
      }
      if (command === 'editor_facts' && args.kind.device?.kind === 'recipe') {
        const facts = await invoke(command, args);
        return {...facts, controls: {...facts.controls, fuel: 'item'},
          machine_energy_source: 'burner', burner_fuel_categories: ['chemical']};
      }
      if (command === 'mechanic_options' && ['item','fluid'].includes(args.field?.prototype) && game.conversions) {
        const {request, mechanic, field} = args;
        if (request.scope.factory !== 2 || request.project !== 1 || request.context_generation !== 20 ||
            request.session !== 'browser' || request.revision !== game.revision)
          throw Error('conversion picker queried the wrong frame');
        if (field.prototype === 'item' && mechanic === 1) return {kind:'prototype',role:'item', names:['iron-plate','steel-plate']};
        if (field.prototype === 'fluid' && mechanic === 2) return {
          kind:'prototype',role:'fluid', names:['steam'],
          inherited_name:game.rows[1].mechanic.type === 'generator' ? 'steam' : undefined,
        };
        throw Error('wrong conversion role');
      }
      if (command === 'mechanic_options' && args.field === 'fuel') {
        if (args.mechanic !== 1 || args.request.scope.factory !== 2 || args.request.project !== 1 ||
            args.request.context_generation !== 20 || args.request.revision !== game.revision ||
            args.request.session !== 'browser') throw Error('wrong fuel inlet or frame');
        if (game.holdFuel) {
          game.fuelPending = true;
          await game.holdFuel;
        }
        return {kind:'fuel',inlet:'item', names:game.fuels ?? []};
      }
      if (command === 'mechanic_options' && args.field === 'module' && game.noModules)
        return {kind:'module', names:[], used:3, slots:4};
      if (command === 'mechanic_options' && args.field === 'module' && game.hold) {
        game.waiting = true;
        await game.hold;
      }
      if (command === 'dispatch' && args.message.action?.action?.['add-mechanic']) {
        const {expected, message} = JSON.parse(JSON.stringify(args));
        game.writes.push({expected, message});
        const {kind, fields} = message.action.action['add-mechanic'].mechanic;
        const recipe = fields.find(f => f.select?.role === 'recipe').select.value;
        game.rows.push({id:901, enabled:true, mechanic:{type:kind, recipe,
          machine:{id:'assembling-machine-2',quality:recipe.quality}, modules:{modules:[],beacons:[]}, fuel:null}});
        game.revision++;
        await new Promise(resolve => game.releaseAdd = resolve);
        return {revision:game.revision, changed:true, history:{}, commands:[], created:{mechanics:[901]}};
      }
      const edit = args?.message?.action?.action?.mechanic;
      if (command !== 'dispatch' || !edit) return invoke(command, args);
      const {expected} = args;
      game.writes.push({expected, edit});
      if (expected && expected.revision !== game.revision) throw {code: 'stale-edit', message: '文档已更新'};
      const result = await invoke(command, args);
      if (result.changed) game.revision++;
      return {...result, revision:game.revision};
    };
  });
  await page.goto(url);
  await page.locator('.mech-card').first().waitFor();
  await page.evaluate(async () => {
    window.game.runtime = (await import('/src/lib/runtime/store.svelte.ts')).runtime;
  });
  const card = id => page.locator('[data-mechanic-id="' + id + '"]');
  const modal = page.locator('.backdrop [aria-modal="true"]');
  const writes = () => page.evaluate(() => window.game.writes);
  const committed = n => page.waitForFunction(n => window.game.writes.length >= n && !window.game.runtime.busy, n);
  const guard = revision => ({session: 'browser', project: 1, revision, context_generation: 20});

  await card(4).locator('.settings-button').click();
  const temp = page.getByRole('dialog', {name: '锅炉设置'}).getByLabel('温度', {exact: true});
  await temp.focus();
  await page.evaluate(async () => {
    const game = window.game;
    game.rows[3].mechanic.input = 39;
    game.revision++;
    await game.runtime.refresh();
  });
  await temp.fill('48');
  await temp.press('Tab');
  await committed(1);
  assert.deepEqual((await writes())[0].expected, guard(1));
  assert.equal(await temp.inputValue(), '39', 'failed change restores the newest value');
  await page.keyboard.press('Escape');

  await card(5).locator('.settings-button').click();
  const neighbours = page.getByLabel('反应堆邻居数');
  await neighbours.fill('1e-400');
  await neighbours.press('Tab');
  await neighbours.focus();
  await neighbours.press('Control+a');
  await neighbours.pressSequentially('1e');
  await neighbours.press('Tab');
  assert.equal((await writes()).length, 1, 'a partial number and an underflow are neither zero nor blank');
  await neighbours.fill('0');
  await neighbours.press('Tab');
  await committed(2);
  await neighbours.fill('');
  await neighbours.press('Tab');
  await committed(3);
  const changes = (await writes()).slice(1);
  assert.deepEqual(changes.map(c => c.expected), [guard(2), guard(3)]);
  assert.deepEqual(changes.map(c => c.edit.action), [{'set-neighbours': 0}, {'set-neighbours': null}]);
  await page.keyboard.press('Escape');

  await card(1).locator('.machine-button').click();
  await modal.locator('.q-chip[aria-label="传说"]').click();
  await page.evaluate(() => { window.game.reviewNext = true; });
  await modal.locator('.foot-actions .primary').click();
  await page.getByText(/当前插件无法生效/).waitFor();
  assert.equal((await writes()).length, 3);
  // Another writer commits after a successful trial and publishes the
  // change. Final dispatch must still carry the original guard.
  await page.evaluate(async () => {
    const game = window.game;
    game.rows[0].mechanic.machine.quality = 'rare';
    game.revision++;
    await game.runtime.refresh();
  });
  await page.getByRole('button', {name:'应用更改', exact:true}).click();
  await committed(4);
  const trial = await page.evaluate(() => window.game.preview);
  assert.deepEqual(trial.expected, guard(4));
  assert.deepEqual(trial.message.action.target, {factory:2});
  assert.deepEqual(trial.message.action.action.mechanic, (await writes())[3].edit);
  assert.deepEqual((await writes())[3].expected, guard(4));
  assert.equal(await page.evaluate(() => window.game.rows[0].mechanic.machine.quality), 'rare');
  assert.deepEqual(await page.evaluate(() => window.game.runtime.captureEdit(1)), guard(5));

  // An old permission lookup may finish after the menu closed and even
  // after another request opened a different picker in the same factory.
  for (const reopen of [false, true]) {
    await card(1).locator('.config-preview').click();
    await page.evaluate(() => {
      const game = window.game;
      game.waiting = false;
      game.hold = new Promise(resolve => game.release = resolve);
    });
    await page.locator('.module-editor [aria-label^="插件槽 1"]').click();
    await page.waitForFunction(() => window.game.waiting);
    await page.keyboard.press('Escape');
    await page.locator('.module-editor').waitFor({state: 'detached'});
    if (reopen) {
      await card(1).locator('.primary').click();
      await modal.waitFor();
    }
    await page.evaluate(async () => {
      window.game.release();
      await window.game.hold;
      await new Promise(requestAnimationFrame);
    });
    if (reopen) assert.match(await modal.innerText(), /选择配方/);
    else assert.equal(await modal.count(), 0);
  }
  assert.equal((await writes()).length, 4);
  await page.keyboard.press('Escape');

  // The previous module is still selected in the draft, but an empty
  // list from Rust must not authorize it or the rest of the catalogue.
  await page.evaluate(() => {window.game.noModules = true;});
  await card(1).locator('.config-preview').click();
  await page.locator('.module-editor [aria-label^="插件槽 1"]').click();
  await modal.locator('.empty').waitFor();
  assert.equal(await modal.locator('.sg-items > button').count(), 0);
  assert.equal(await modal.locator('.foot-actions .primary').isDisabled(), true);
  await modal.getByRole('textbox', {name:'搜索原型'}).fill('速度');
  assert.equal(await modal.locator('.search-list > button').count(), 0);
  await page.keyboard.press('Enter');
  assert.equal((await writes()).length, 4);
  await page.keyboard.press('Escape');
  await modal.waitFor({state:'detached'});
  if (await page.locator('.module-editor').isVisible()) await page.keyboard.press('Escape');

  // No compatible fuel means an empty choice, never a free-form flow picker.
  await card(1).locator('.settings-button').click();
  const fuel = page.getByRole('button', {name: '燃料：自动', exact: true});
  await fuel.click();
  await page.getByText('当前目录没有符合设备要求的物品燃料', {exact: true}).waitFor();
  assert.equal(await modal.count(), 0);
  await page.evaluate(() => {
    const {runtime} = window.game;
    const entries = runtime.catalogIndex.entries.map(entry => {
      if (entry.kind !== 'item') return entry;
      // Both are tagged as chemical, but only coal can use this burner.
      if (['coal','iron-plate'].includes(entry.name)) return {...entry, fuel_value_j: 4e6, fuel_categories: ['chemical']};
      if (entry.name === 'iron-ore') return {...entry, fuel_value_j: 4e6, fuel_categories: ['nuclear']};
      return entry;
    });
    runtime.catalogIndex = {...runtime.catalogIndex, entries};
    window.game.fuels = ['coal'];
    window.game.holdFuel = new Promise(resolve => window.game.releaseFuel = resolve);
  });
  await fuel.click();
  await page.waitForFunction(() => window.game.fuelPending);
  await page.keyboard.press('Escape');
  await fuel.waitFor({state:'detached'});
  await page.evaluate(() => window.game.releaseFuel());
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
  assert.equal(await modal.count(), 0, 'closing the menu cancels a pending fuel picker');
  await card(1).locator('.settings-button').click();
  await fuel.click();
  await modal.waitFor();
  assert.equal(await modal.locator('.kind-tabs').count(), 0, 'only item fuel can be selected');
  assert.deepEqual(await modal.locator('.sg-items > button').evaluateAll(
    buttons => buttons.map(button => button.getAttribute('aria-label'))), ['煤炭']);
  await modal.locator('.q-chip[aria-label="稀有"]').click();
  await modal.getByRole('button', {name: '煤炭', exact: true}).click();
  await committed(5);
  const choice = (await writes())[4];
  assert.deepEqual(choice.expected, guard(5));
  assert.deepEqual(choice.edit.action, {'set-fuel': {kind: 'item', item: {id: 'coal', quality: 'rare'}}});
  // A named fuel retains its old grade even when the inlet still accepts coal
  // and the current catalog offers only one replacement grade.
  await page.evaluate(() => {
    game.runtime.catalogIndex = {...game.runtime.catalogIndex, qualities:['normal']};
  });
  await page.getByRole('button', {name:/^煤炭 · /}).click();
  await modal.getByText('当前品质不可用，请重选', {exact:true}).waitFor();
  assert.equal(await modal.locator('.q-chip.active').count(), 0);
  assert.equal(await modal.locator('.foot-actions .primary').isDisabled(), true);
  await modal.getByLabel('搜索原型').press('Enter');
  await modal.locator('.q-chip[aria-label="普通"]').click();
  assert.equal(await modal.locator('.foot-actions .primary').isEnabled(), true);
  await modal.getByRole('button', {name:'取消', exact:true}).click();
  assert.equal((await writes()).length, 5);
  assert.equal(await page.evaluate(() => game.rows[0].mechanic.fuel.item.quality), 'rare');
  await page.getByRole('button', {name: '恢复自动', exact: true}).click();
  await committed(6);
  assert.deepEqual((await writes())[5].edit.action, {'set-fuel': null});
  await page.keyboard.press('Escape');

  // Pick before inserting. The receipt can arrive after another writer's
  // notification, but neither row should require a follow-up field edit.
  await page.evaluate(() => {
    game.runtime.catalogIndex = {...game.runtime.catalogIndex, qualities:['rare']};
  });
  await page.getByTitle('选择机制类型并添加到当前工厂').click();
  await page.locator('.mech-add-menu').getByRole('button', {name:'配方', exact:true}).click();
  await modal.getByLabel('搜索原型').fill('steel-plate');
  assert.equal((await writes()).length, 6);
  assert.equal(await modal.locator('.q-chip').count(), 0, 'a new recipe defaults to the only legal grade');
  await modal.getByRole('button', {name:'钢材', exact:true}).click();
  await page.waitForFunction(() => !!window.game.releaseAdd);
  assert.deepEqual((await writes())[6], {expected:guard(7),message:{scope:'edit',action:{
    project:1, target:{factory:2}, action:{'add-mechanic':{mechanic:{kind:'recipe',fields:[
      {select:{role:'recipe',value:{id:'steel-plate',quality:'rare'}}},
    ]}}},
  }}});
  await page.evaluate(async () => {
    const game = window.game;
    game.rows.push({...structuredClone(game.rows[0]), id:902});
    game.revision++;
    await game.runtime.refresh();
    game.releaseAdd();
  });
  await committed(7);
  assert.equal((await writes()).length, 7);
  await modal.waitFor({state:'detached'});
  assert.deepEqual(await page.evaluate(() => window.game.rows.slice(-2).map(r => [r.id, r.mechanic.recipe.id])),
    [[901,'steel-plate'], [902,'iron-plate']]);

  // The saved machine still carries rare, but only normal is available.
  // Opening or cancelling repair must not silently change its quality.
  const revision = await page.evaluate(() => {
    const game = window.game;
    game.runtime.catalogIndex = {...game.runtime.catalogIndex, qualities: ['normal']};
    return game.revision;
  });
  const machine = card(1).locator('.machine-button');
  const confirm = modal.locator('.foot-actions .primary');
  await machine.click();
  await modal.waitFor();
  assert.equal(await modal.locator('.q-chip').count(), 1);
  assert.equal(await modal.locator('.q-chip.active').count(), 0);
  assert.equal(await confirm.isDisabled(), true);
  await modal.getByLabel('搜索原型').press('Enter');
  assert.equal(await modal.isVisible(), true, 'Enter cannot submit an unavailable quality');
  await modal.locator('.q-chip[aria-label="普通"]').click();
  assert.equal(await confirm.isEnabled(), true);
  await page.keyboard.press('Escape');
  await modal.waitFor({state:'detached'});
  assert.equal((await writes()).length, 7);
  assert.equal(await page.evaluate(() => window.game.rows[0].mechanic.machine.quality), 'rare');

  await machine.click();
  await modal.getByLabel('搜索原型').press('Alt+1');
  await confirm.click();
  await committed(8);
  const repaired = (await writes())[7];
  assert.deepEqual(repaired.expected, guard(revision));
  assert.deepEqual(repaired.edit, {
    mechanic:1, action:{select:{role:'machine',value:{id:'assembling-machine-2', quality:'normal'}}},
  });
  await machine.click();
  await modal.waitFor();
  assert.equal(await modal.locator('.q-chip').count(), 0, 'valid single-quality selections stay one-click');
  await page.keyboard.press('Escape');
  await modal.waitFor({state:'detached'});

  // The fixture labels these two items as plates, with no seed tags. A mod
  // may plant them anyway. Use the active World, not catalog category labels.
  const conversionRevision = await page.evaluate(async () => {
    const game = window.game;
    game.conversions = true;
    game.rows[0].mechanic = {type:'plant', item:{id:'iron-plate',quality:'rare'}};
    game.rows[1].mechanic = {type:'fluid-fuel', fluid:''};
    game.runtime.catalogIndex = {...game.runtime.catalogIndex, qualities:['normal','rare']};
    game.revision++;
    await game.runtime.refresh();
    return game.revision;
  });
  await card(1).locator('.primary').click();
  await modal.waitFor();
  const offered = () => modal.locator('.sg-items > button').evaluateAll(
    entries => entries.map(button => button.getAttribute('aria-label')).sort());
  assert.deepEqual(await offered(), ['铁板','钢材'].sort());
  assert.equal(await modal.locator('.sg-items > button.active').getAttribute('aria-label'), '铁板');
  assert.equal(await modal.locator('.q-chip.active').getAttribute('aria-label'), '稀有');
  await modal.getByRole('button', {name:'钢材',exact:true}).click();
  await confirm.click();
  await committed(9);
  assert.deepEqual((await writes())[8], {
    edit:{mechanic:1,action:{select:{role:'item',value:{id:'steel-plate',quality:'rare'}}}},expected:guard(conversionRevision),
  });
  await card(2).locator('.primary').click();
  await modal.waitFor();
  assert.deepEqual(await offered(), ['蒸汽']);
  assert.equal(await modal.getByText(/跟随设备/).count(), 0, 'an independent conversion cannot inherit');
  await modal.getByRole('button',{name:'蒸汽',exact:true}).click();
  await committed(10);
  assert.deepEqual((await writes())[9], {
    edit:{mechanic:2,action:{select:{role:'fluid',value:'steam'}}},expected:guard(conversionRevision + 1),
  });
  const deviceRevision = await page.evaluate(async () => {
    game.rows[1].mechanic = {type:'generator',machine:{id:'boiler',quality:'normal'},fluid:'steam',input:165};
    game.revision++;
    await game.runtime.refresh();
    return game.revision;
  });
  const inlet = card(2).locator('[data-component="fluid"]');
  await inlet.click();
  await modal.getByRole('button',{name:/^跟随设备 · 蒸汽/}).click();
  await committed(11);
  assert.deepEqual((await writes())[10],{
    edit:{mechanic:2,action:{inherit:'fluid'}},expected:guard(deviceRevision),
  });
  assert.equal(await page.evaluate(() => game.rows[1].mechanic.input),165);
  await inlet.click();
  const follows = modal.getByRole('button',{name:/^已跟随设备 · 蒸汽/});
  await follows.waitFor();
  assert.equal(await follows.isDisabled(),true);
  await modal.getByRole('button',{name:'蒸汽',exact:true}).click();
  await committed(12);
  assert.deepEqual((await writes())[11],{
    edit:{mechanic:2,action:{select:{role:'fluid',value:'steam'}}},expected:guard(deviceRevision+1),
  });

  // A draft has no saved item. Its placeholder normal must not require a repair.
  const draftRevision = await page.evaluate(async () => {
    game.rows[0].mechanic = {type:'plant',item:{id:'',quality:'normal'}};
    game.revision++;
    await game.runtime.refresh();
    game.runtime.catalogIndex = {...game.runtime.catalogIndex, qualities:['rare']};
    return game.revision;
  });
  await card(1).locator('.primary').click();
  await modal.waitFor();
  assert.equal(await modal.locator('.q-chip').count(), 0);
  await modal.getByRole('button', {name:'钢材',exact:true}).click();
  await committed(13);
  assert.deepEqual((await writes())[12], {
    edit:{mechanic:1,action:{select:{role:'item',value:{id:'steel-plate',quality:'rare'}}}},expected:guard(draftRevision),
  });
  assert.deepEqual(errors, []);
}
