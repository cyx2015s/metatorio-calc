// Pages are independently cached by row. Graph consumers must never observe
// an incomplete flow index, even when a superseded request finishes last.
const {withBrowser, waitFor} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({port:Number(process.env.UI_TEST_PORT || 5368)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1600,height:1000}}), errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page, 1);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0];
    const universe = {id:7, discover_sites:true, settings:{location:null,surface:null}, name:'分批构图', mechanics:[], external_inputs:[], targets:[],
      target_expressions:[], strict_source:true, strict_sink:false};
    project.scopes.push(universe);
    const control = window.__index = {
      rev:0, calls:[], blocked:new Map(), fail:true,
      replace(n, planet) {
        this.rev++;
        universe.mechanics=Array.from({length:n}, (_,i)=>({
          id:100+i, enabled:true, location:{kind:'planet',name:planet},
          mechanic:structuredClone(project.scopes[0].mechanics[0].mechanic),
        }));
      },
    };
    const invoke=window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke=async (cmd,args={})=>{
      const rev=control.rev;
      if (cmd==='sync_document') {
        const sync=await invoke(cmd,args);
        return {...sync, revision:rev, solve_generations:window.__scopeVersions(sync.update.document,rev)};
      }
      if (cmd === 'solve_scope' && args.target === 7) return {session:'browser',scope:7,project:1,revision:rev,
        status:{status:'solved',cost:0,mechanics:[],flows:[]},report:{}};
      if (cmd!=='mechanic_preview_batch' || !(args.request.scope === 7)) return invoke(cmd,args);
      const rows=args.rows;
      control.calls.push([rev,rows[0][0],rows.length]);
      const values=rows.map(([i,id])=>{
        const row=universe.mechanics[i];
        if (row.id!==id) throw Error('stale address');
        if (rev===2 && i===0 && control.fail) { control.fail=false; return null; }
        if (rev===2 && i===1) return {id,flows:null};
        if (rev===2 && i===2) return {id,flows:[]};
        const key=rev===1 ? 'coal' : i===0 ? 'iron-ore' : 'iron-plate';
        const flow={location:row.location,flow:{Item:{id:key,quality:'normal'}}};
        return {id,error:null,solar_balance:null,flows:[[{location:flow.location,flow:flow.flow},1]]};
      });
      if (rows[0][0]===control.size) {
        await new Promise(release=>control.blocked.set(rev,release));
      }
      return values;
    };
  });
  await page.goto(url);
  await page.locator('.mech-card').first().waitFor();
  const size=await page.evaluate(async ()=>{
    const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
    const {FLOW_PAGE_SIZE}=await import('/src/lib/mechanic-filter.ts');
    window.__index.runtime=runtime;
    window.__index.size=FLOW_PAGE_SIZE;
    await runtime.selectScope({project:1,target:7});
    return FLOW_PAGE_SIZE;
  });
  await page.getByRole('button',{name:'网络',exact:true}).click();
  const graph=page.getByRole('region',{name:'机制网络视图'});
  const status=graph.locator('.network-status');
  const ready=()=>waitFor(async()=>await graph.getAttribute('data-network-ready')==='true');
  await ready();
  const total=2*size+3;
  for (const [rev, planet] of [[1,'nauvis'],[2,'gleba']]) {
    await page.evaluate(async ({total,planet})=>{
      const s=window.__index;
      s.replace(total,planet);
      await s.runtime.refresh();
    },{total,planet});
    await page.waitForFunction(rev=>window.__index.blocked.has(rev),rev);
    await status.getByText(`展开 ${size} / ${total}`,{exact:true}).waitFor();
    assert.match(await status.textContent(),/0 条关系/,'a page cannot publish a partial graph');
    assert.equal(await graph.getAttribute('data-network-ready'),'false');
    assert.equal(await graph.getByRole('button',{name:'导出 PNG'}).isDisabled(),true);
    assert.equal(await graph.getByRole('button',{name:'重试展开'}).count(),0);
  }
  const release=rev=>page.evaluate(rev=>window.__index.blocked.get(rev)(),rev);
  await release(2);
  await ready();
  assert.match(await status.textContent(),/1 条关系/);
  assert.equal(await status.getByText('1 个机制展开失败',{exact:true}).count(),1);
  assert.equal(await status.getByText('1 个机制未展开出生产列',{exact:true}).count(),1);
  await graph.getByRole('button',{name:'重试展开'}).click();
  await waitFor(async()=>/2 条关系/.test(await status.textContent()));
  await ready();
  // A retired reader cannot publish or start its third page.
  await release(1);
  await page.evaluate(()=>new Promise(requestAnimationFrame));
  assert.match(await status.textContent(),/2 条关系/);
  assert.doesNotMatch(await status.textContent(),/展开失败/);
  assert.equal(await graph.getByRole('button',{name:'重试展开'}).count(),0);
  assert.equal(await status.getByText('1 个机制未展开出生产列',{exact:true}).count(),1);
  await page.getByRole('button',{name:'筛选',exact:true}).click();
  const filter=page.getByRole('region',{name:'机制流筛选'});
  await filter.getByText('1 个机制未展开出生产列',{exact:true}).waitFor();
  assert.equal(await filter.getByRole('button',{name:'重试',exact:true}).count(),0);
  assert.deepEqual(await page.evaluate(()=>window.__index.calls),[
    [1,0,size],[1,size,size],[2,0,size],[2,size,size],[2,size*2,3],[2,0,1],
  ]);
  assert.deepEqual(errors,[]);
  console.log('Network index passes progress, interrupted refresh, late reply and sparse retry checks.');
}).catch(error=>{console.error(error);process.exitCode=1;});
