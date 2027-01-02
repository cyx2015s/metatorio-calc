const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const {routes}=require('./route-fixture.cjs');
const assert = require('node:assert/strict');

withBrowser({port: Number(process.env.UI_TEST_PORT || 5367)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1600,height:1000}}), errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 1, false, routes);
  await page.addInitScript(() => {
    const p = window.__layoutDocument.projects[0], factory = p.scopes[0];
    const at = name => ({kind:'planet', name}), item = id => ({id,quality:'normal'});
    // Same scope and row numbers on purpose. A local launch and the two
    // cargo directions must not share a picker, coefficients or search terms.
    const mechanics = Array.from({length:1027}, (_,i) => ({
      id:i+1, enabled:i!==444, location:at('nauvis'),
      mechanic:structuredClone(factory.mechanics[0].mechanic),
    }));
    mechanics[1].mechanic = {type:'solar', machine:item('solar-panel'), accumulator:item('accumulator')};
    mechanics[2].mechanic = {type:'process',process:window.__testRoutes[0].process,peer:{kind:'space'},item:item('iron-plate')};
    const located = {location:at('vulcanus'), flow:{Item:item('iron-plate')}};
    const u = {id:12, discover_sites:true, settings:{location:null,surface:null},name:'分页验证',mechanics,strict_source:true,strict_sink:false,
      external_inputs:[{id:8,...located,penalty:1}],targets:[{id:9,...located,amount:1}],target_expressions:[]};
    p.scopes.push(u);
    const s = window.__pages = {p,u,revision:0,session:'browser',game:1,level:0,calls:[],updates:[],sources:0,invalid:0,
      relocate(index, name) {
        mechanics[index].location = at(name);
        this.patch = {kind:'row', base:this.revision, project:p.id, scope:u.id,
          index, entry:structuredClone(mechanics[index])};
        this.revision++;
      },
      hold(cmd) {
        let signal, release;
        const started = new Promise(r => signal = r), gate = new Promise(r => release = r);
        this.block = {cmd, signal, gate};
        return {started, release};
      }};
    let fail = true;
    const original = window.__TAURI_INTERNALS__.invoke;
    window.__catalogSource = () => ({session:s.session, installation:s.game});
    window.__TAURI_INTERNALS__.invoke = async (cmd,args={}) => {
      if (cmd === 'sync_document') {
        const sync = await original(cmd,args);
        const update = s.patch && args.base === s.patch.base && s.revision === args.base + 1
          ? structuredClone(s.patch) : sync.update;
        s.updates.push(update.kind);
        return {...sync,update,session:s.session,revision:s.revision,context_generations:[[1,s.game]],
          implicit_quality:s.level ? [[1,u.id,s.level]] : [],
          solve_generations:window.__scopeVersions(sync.update.document,s.revision)};
      }
      if (cmd === 'solve_scope' && args.target === u.id) return {session:s.session,scope:u.id,project:p.id,revision:s.revision,
        status:{status:'solved',cost:0,mechanics:[],flows:[]},report:{context_generation:s.game}};
      if (cmd === 'natural_sources' && args.request.scope !== u.id) {
        return [{location:null, flow:{Entity:item('ground')}}];
      }
      if (cmd !== 'natural_sources' && (cmd !== 'mechanic_preview_batch' || args.request.scope !== u.id)) return original(cmd,args);
      const request = args.request;
      if (request.project !== p.id || request.scope !== u.id || request.revision !== s.revision ||
          request.session !== s.session || request.context_generation !== s.game ||
          (args.rows && (args.rows.length>512 || args.rows.some(([i,id]) => mechanics[i]?.id!==id)))) {
        s.invalid++;
        throw Error('wrong revision, page or address');
      }
      const stamp = (s.session==='browser' ? s.game : 20) + s.level;
      let reply;
      if (cmd === 'natural_sources') {
        s.sources++;
        reply = [located, {location:at('vulcanus'),flow:{Entity:item('source-'+s.session)}}];
      } else {
        s.calls.push(args.rows);
        reply = args.rows.map(([i,id]) => {
          if (id===999 && fail) { fail=false; return {id:-1,flows:[],error:null,solar_balance:null}; }
          const {location, mechanic} = mechanics[i];
          const amount = mechanic.process && window.__testProcess(mechanic.process)?.route?.input.end==='host' ? -stamp : stamp;
          return {id,error:null,flows:[[{location,flow:'Electricity'},amount]],
            solar_balance:id===2 ? {continuous_daylight:false,average_power:42,peak_power:60,
              cycle_seconds:420,surplus_per_cycle:100,accumulator_capacity:500,recommended_accumulators:0.2} : null};
        });
      }
      if (s.block?.cmd===cmd) {
        const hold=s.block;
        s.block=null;
        hold.signal();
        await hold.gate;
      }
      return reply;
    };
  });

  await page.goto(url);
  await page.locator('.mech-card .flow-chip').first().waitFor();
  await page.evaluate(async () => {
    const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
    window.__pages.runtime=runtime;
    await runtime.selectScope({project:1,target:12});
  });
  await waitFor(() => page.evaluate(() => window.__pages.calls.length && window.__pages.sources));
  await page.locator('.mech-card .flow-chip').first().waitFor();
  assert.ok(await page.evaluate(() => window.__pages.calls.flat().length < 1027),
    'visible cards and the supply panel do not read all rows');
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  const panel=page.getByRole('region',{name:'机制流筛选'});
  await panel.getByText('1 个机制读取失败，尚未判定').waitFor();
  await panel.getByRole('button',{name:'重试',exact:true}).click();
  await waitFor(async () => !/正在读取|读取失败/.test(await panel.textContent()));
  const batches=await page.evaluate(() => window.__pages.calls);
  assert.ok(batches.some(rows => rows.length>1));
  assert.equal(new Set(batches.flat().map(([,id]) => id)).size,1027);
  assert.deepEqual(batches.at(-1),[[998,999]], 'a failed row alone is retried');
  const query=panel.getByLabel('即时搜索机制');
  for (const [text,count] of [['item-launch',0],['发射',0],[routes[0].process.id,1],['火箭发运',1]]) {
    await query.fill(text);
    await panel.getByText(`显示 ${count} / 1027 个机制`,{exact:true}).waitFor();
  }
  await query.fill('');
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  await page.evaluate(() => window.__pages.runtime.selectScope({project:1,target:2}));
  await page.locator('.mech-card .flow-chip').first().waitFor();

  const result = await page.evaluate(async () => {
    const s=window.__pages, r=s.runtime;
    const local = {project:1,target:2}, scope = {project:1,target:12};
    const row = i => r.document.projects[0].scopes[1].mechanics[i];
    const read = i => r.loadMechanicPreview(scope,row(i));
    const first = async i => (await read(i)).flows[0];
    const failed = promise => promise.then(()=>false,()=>true);
    const calls = () => s.calls.splice(0).flat();
    const refresh = () => { s.revision++; return r.refresh(); };
    r.clearMechanicFlowCache();
    calls();
    const [ordinary, located, solar] = await Promise.all([
      r.loadMechanicPreview(local, r.selectedScope.mechanics[0]),
      Promise.all([0,1,2].map(first)), r.loadSolarBalance(scope,row(1)),
    ]);
    const mixed = [ordinary.flows[0].location ?? null, located[0].location.name,
      located[2].amount, solar.average_power, calls()];
    s.u.targets[0].amount++;
    s.u.external_inputs[0].penalty++;
    s.u.mechanics[1].enabled=false;
    await refresh();
    await Promise.all([0,1,2].map(read));
    const unchanged=calls();
    s.p.settings.orbital_transport_costs={rocket_export_per_kg:7};
    await refresh();
    await Promise.all([0,1,2].map(read));
    const prices=calls();
    const before=row(2);
    const impostor={...before,mechanic:{type:'item-launch',item:before.mechanic.item,launch:'weight'}};
    const localInstead=await failed(r.loadMechanicPreview(scope,impostor));
    s.u.mechanics[2].mechanic.process=window.__testRoutes[1].process;
    await refresh();
    const direction=[await failed(r.loadMechanicPreview(scope,before)),(await first(2)).amount,calls()];

    // The ordinary factory and the universe both own row #1 in table #2.
    // A location-only patch must touch exactly the latter, and invalidate
    // its preview even when the mechanism components keep their identity.
    const old=row(0), factoryRow=r.selectedScope.mechanics[0], cursor=s.updates.length;
    s.relocate(0, 'gleba');
    await r.refresh();
    const relocated=[s.updates.slice(cursor), factoryRow===r.selectedScope.mechanics[0],
      !('location' in factoryRow), row(0)!==old, row(0).mechanic===old.mechanic, row(0).location.name];
    const gate=s.hold('mechanic_preview_batch'), pending=failed(read(0));
    await gate.started;
    const moved=s.u.mechanics.shift();
    moved.location.name='fulgora';
    s.u.mechanics.splice(4,0,moved);
    await refresh();
    const current=await first(4);
    gate.release();
    const movement = [await pending, await failed(r.loadMechanicPreview(scope,old)),
      current.location.name, (await first(4)).location.name, calls()];

    s.u.overrides=[{field:'mining_productivity',value:0.7}];
    await refresh();
    await read(4);
    const localSetting=calls();
    s.p.settings.mining_productivity=0.3;
    await refresh();
    await read(4);
    const masked=calls();
    s.u.overrides=[];
    await refresh();
    await read(4);
    const inherited=calls();
    s.level=2;
    await refresh();
    const grade=(await first(4)).amount;
    s.game=2;
    await r.refresh();
    const replaced=(await first(4)).amount;

    // Same IDs, revision, document, settings and catalog stamp in another
    // workspace. Never let a late row revive the old workspace's results.
    r.clearMechanicFlowCache();
    calls();
    const pageGate=s.hold('mechanic_preview_batch'), oldPage=failed(read(4));
    await pageGate.started;
    s.session='next';
    await r.refresh();
    const newPage=await first(4);
    pageGate.release();
    const late=[await oldPage,newPage.amount,(await first(4)).amount,calls()];
    return {mixed,unchanged,prices,localInstead,direction,relocated,movement,localSetting,masked,inherited,grade,replaced,late,invalid:s.invalid};
  });
  assert.deepEqual(result,{
    mixed:[null,'nauvis',-1,42,[[0,1],[1,2],[2,3]]], unchanged:[], prices:[[2,3]],
    relocated:[['row'],true,true,true,true,'gleba'],
    localInstead:true, direction:[true,1,[[2,3]]], movement:[true,true,'fulgora','fulgora',[[0,1],[4,1]]],
    localSetting:[[4,1]], masked:[], inherited:[[4,1]], grade:3,replaced:4,
    late:[true,22,22,[[4,1],[4,1]]], invalid:0,
  });

  // The panel reads the active scope. Its request can still be outstanding
  // when an identical document is opened in a different workspace.
  await page.evaluate(() => window.__pages.runtime.selectScope({project:1,target:12}));
  const implicit = page.locator('.inputs-panel .implicit');
  await implicit.filter({hasText:'source-next'}).waitFor();
  await page.evaluate(() => {
    const s = window.__pages;
    s.delayed = s.hold('natural_sources');
    s.runtime.clearMechanicFlowCache();
  });
  await waitFor(() => page.evaluate(() => !window.__pages.block && window.__pages.runtime.sourcesPending));
  await page.evaluate(async () => {
    const s = window.__pages;
    s.session = 'reopened';
    await s.runtime.refresh();
  });
  await implicit.filter({hasText:'source-reopened'}).waitFor();
  const published = await page.evaluate(async () => {
    const s = window.__pages, r = s.runtime, count = s.sources;
    s.delayed.release();
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    return [s.invalid, r.sourcesPending, !!r.sourceError, s.sources === count,
      r.implicitSources.map(({flow, location}) => [location.name, flow.Entity.id])];
  });
  assert.deepEqual(published, [0, false, false, true, [['vulcanus','source-reopened']]]);
  assert.equal(await implicit.count(), 1);
  assert.deepEqual(errors, []);
  console.log('Universe previews passed: sparse pages, source isolation, moved contents, shared ceilings and late sessions.');
}).catch(error => {console.error(error); process.exitCode=1;});
