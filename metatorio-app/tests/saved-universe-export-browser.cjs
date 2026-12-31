const {createPngNativeBridge}=require('./png-native-bridge.cjs');
// Opt-in end-to-end PNG rendering of real saved-project expansion/solve fixtures.
// Prepare with external_universe_export.rs; no fixture contents are printed.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const {seed,waitFor}=require('./mechanic-layout.cjs');
const assert=require('node:assert/strict');
const {isDeepStrictEqual}=require('node:util');
const fs=require('node:fs');
const path=require('node:path');
const {spawn}=require('node:child_process');
const fixturePath=process.env.METATORIO_NETWORK_FIXTURE;
assert.ok(fixturePath,'METATORIO_NETWORK_FIXTURE is required');
const fixture=JSON.parse(fs.readFileSync(fixturePath,'utf8'));
const selected=fixture.universes.filter(e=>!process.env.METATORIO_FIXTURE_UNIVERSE||String(e.universe)===process.env.METATORIO_FIXTURE_UNIVERSE);
assert.ok(selected.length, 'The fixture has no matching universe');
// With recipe merging and intermediate collapsing disabled, each distinct
// nonzero input/output port of a row should produce one directed flow edge.
function topology(rows, preview, clustered) {
 const ports={input:0,output:0};
 for(const [index,row] of preview.entries()) {
  const seen=new Set();
  for(const [location,flow,amount] of row.flows??[]) {
   if(!amount || clustered && !isDeepStrictEqual(location,rows[index].location))continue;
   const direction=amount<0?'input':'output';
   const key=JSON.stringify([location,flow,direction]);
   if(!seen.has(key))ports[direction]++;
   seen.add(key);
  }
 }
 return {mechanics:rows.length,...ports};
}
const out=path.resolve(process.env.METATORIO_NETWORK_PNG_OUT||path.dirname(fixturePath));
const root=path.resolve(__dirname,'..'),port=5218,url=`http://127.0.0.1:${port}`;
(async()=>{
 const server=spawn(process.execPath,[path.join(root,'node_modules/vite/bin/vite.js'),...(process.env.NETWORK_PREVIEW?['preview']:[]),'--host','127.0.0.1','--port',String(port),'--strictPort'],{cwd:root,windowsHide:true,stdio:'ignore'});
 let browser;
 const bridge=createPngNativeBridge(process.env.METATORIO_PNG_BRIDGE||path.resolve(root,'../target/debug/examples/network-png-bridge.exe'));
 try {
  await waitFor(async()=>{try{return(await fetch(url)).ok}catch{return false}},600);
  browser=await chromium.launch({headless:true,...(process.env.METATORIO_DEBUG_PORT?{args:[`--remote-debugging-port=${process.env.METATORIO_DEBUG_PORT}`]}:{}),...(process.env.BROWSER_EXECUTABLE?{executablePath:process.env.BROWSER_EXECUTABLE}:{})});
  for(const entry of selected) {
   const workspace=fixture.document.projects.find(p=>p.id===entry.project).scopes.find(table=>table.id.universe===entry.universe);
   assert.ok(workspace.mechanics.every(row=>row.location), 'Regenerate the editor document with external_universe_export');
   assert.deepEqual(entry.preview.mechanics.map(row=>row.id), workspace.mechanics.map(row=>row.id));
   const page=await browser.newPage({viewport:{width:1600,height:1000}});page.setDefaultTimeout(600000);
   const errors=[];page.on('pageerror',e=>{errors.push(String(e));console.error(String(e));});
   const progress=new Map();
   await page.exposeFunction('__nativePng',async(command,args)=>{
    if(command==='begin_network_png'){
     const info=await bridge.call({cmd:'begin',path:path.join(out,args.fileName),width:args.width,height:args.height});
     progress.set(info.id,{done:0,total:Math.ceil(info.width/info.tile_width)*Math.ceil(info.height/info.tile_height)});return info;
    }
    if(command==='write_network_png_tile'){
     await bridge.call({cmd:'tile',id:args.exportId,x:args.x,y:args.y,imageBase64:args.imageBase64});
     const p=progress.get(args.exportId);p.done++;if(p.done===1||p.done%10===0||p.done===p.total)console.log(JSON.stringify({universe:entry.universe,tiles:p.done,total:p.total}));return;
    }
    if(command==='abort_network_png')return bridge.call({cmd:'abort',id:args.exportId});
    const dest=await bridge.call({cmd:'finish',id:args.exportId});
    const header=Buffer.alloc(24),file=fs.openSync(dest,'r');try{fs.readSync(file,header,0,24,0)}finally{fs.closeSync(file)};
    assert.equal(header.subarray(1,4).toString(),'PNG');
    return {path:dest,width:header.readUInt32BE(16),height:header.readUInt32BE(20)};
   });
   await seed(page,1);
   await page.addInitScript(({document:doc,entry})=>{
    doc.projects=doc.projects.filter(p=>p.id===entry.project);
    const project=doc.projects[0];
    project.scopes=project.scopes.filter(table=>table.id.universe===entry.universe);
    const raw=window.__TAURI_INTERNALS__.invoke;
    window.__catalogSource = () => ({active:doc.projects[0].context_id ?? 'test', installation:entry.solved.report.context_generation ?? null});
    window.__realFixtureExports=[];
    window.__TAURI_INTERNALS__.invoke=async(command,args={})=>{
     if(command==='sync_document') {
      const sync=await raw(command,args),generation=entry.solved.report.context_generation;
      return {...sync,revision:entry.solved.revision,
        update:{kind:'full',document:structuredClone(doc)},solve_generations:window.__scopeVersions(doc,entry.solved.revision),
       context_generations:generation==null?[]:[[entry.project,generation]]};
     }
     if(command==='list_contexts') {
      const original=await raw(command,args),id=doc.projects[0].context_id||'test';
      return {active:id,contexts:[{...original.contexts[0],id,name:id}]};
     }
     if(command==='natural_sources')return args.request.scope.universe == null ? [] : entry.preview.sources;
     if(command==='mechanic_preview_batch' && 'universe' in args.request.scope)return args.rows.map(([index,id])=>{
      if(args.request.project!==entry.project || args.request.scope.universe!==entry.universe)throw Error('wrong preview owner');
      const row=entry.preview.mechanics[index];
      if(row?.id!==id) throw Error('saved universe row address mismatch');
      return row;
     });
     if(command==='solve_scope' && 'universe' in args.target)return {session:'browser',scope:'universe',result:entry.solved};
     if(command==='icon') {
      const canvas=document.createElement('canvas');canvas.width=canvas.height=32;
      const ctx=canvas.getContext('2d');ctx.fillStyle=args.ty==='planet'?'#4b9cbd':'#8b9b65';ctx.fillRect(0,0,32,32);
      return Array.from(atob(canvas.toDataURL().split(',')[1]),c=>c.charCodeAt(0));
     }
     if(command==='begin_network_png') {
      return window.__nativePng(command,{...args,fileName:`fixture-${entry.universe}-${window.__realFixtureExports.length}.png`});
     }
     if(command==='write_network_png_tile'||command==='abort_network_png')return window.__nativePng(command,args);
     if(command==='finish_network_png') {
      const saved=await window.__nativePng(command,args);window.__realFixtureExports.push(saved);return saved.path;
     }
     return raw(command,args);
    };
   },{document:fixture.document,entry});
   await page.goto(url);
   await page.getByRole('button',{name:workspace.name,exact:true}).click();
   await page.getByRole('button',{name:'更多机制操作',exact:true}).click();
   const merge=page.getByRole('button',{name:/配方合并/});
   if(await merge.evaluate(button=>button.classList.contains('active')))await merge.click();
   await page.locator('.menu-catcher').click({position:{x:2,y:2}});
   await page.getByRole('button',{name:'网络',exact:true}).click();
   console.log(JSON.stringify({universe:entry.universe,phase:'layout'}));
   const graph=page.getByRole('region',{name:'机制网络视图',exact:true});
   await graph.getByLabel('仅启用').uncheck();
   await graph.getByLabel('折叠中间流').uncheck();
   await graph.getByLabel('能量与污染').check();
   await waitFor(async()=>{const failure=await graph.getByRole('alert').allTextContents();if(failure.some(Boolean))throw Error(failure.join('\n'));return await graph.getAttribute('data-network-ready')==='true'},12000);
   for(const clustered of [false,true]) {
    if(clustered){await page.getByLabel('按地点聚类').check();await waitFor(async()=>await graph.locator('.network-canvas').evaluate(el=>el._cyreg?.cy.nodes('[kind="location"]').length>0),12000);}
    await waitFor(async()=>{const failure=await graph.getByRole('alert').allTextContents();if(failure.some(Boolean))throw Error(failure.join('\n'));return await graph.getAttribute('data-network-ready')==='true'},12000);
    const bounds=await graph.locator('.network-canvas').evaluate(el=>{
     const cy=el._cyreg.cy,b=cy.elements().boundingBox();
     const flows=cy.edges('[kind="flow"]');
     const topology={mechanics:cy.nodes('[kind="mechanic"]').length,
       input:flows.filter(edge=>edge.source().data('kind')==='flow'&&edge.target().data('kind')==='mechanic').length,
       output:flows.filter(edge=>edge.source().data('kind')==='mechanic'&&edge.target().data('kind')==='flow').length};
     return {width:b.w,height:b.h,nodes:cy.nodes().length,edges:cy.edges().length,topology};
    });
    assert.deepEqual(bounds.topology,topology(workspace.mechanics,entry.preview.mechanics,clustered));
    if(!clustered)assert.ok(bounds.topology.input+bounds.topology.output>1,'Expected a connected production network');
    assert.equal(await graph.getByRole('button',{name:'重试展开'}).count(),0,'All saved preview rows were read');
    const noColumn=entry.preview.mechanics.filter(row=>row.flows===null).length;
    if(noColumn)assert.equal(await graph.getByText(noColumn+' 个机制未展开出生产列',{exact:true}).count(),1);
    const count=await page.evaluate(()=>window.__realFixtureExports.length);
    console.log(JSON.stringify({universe:entry.universe,clustered,phase:'export',...bounds}));
    await graph.getByRole('button',{name:'导出 PNG',exact:true}).click();
    try {
      await waitFor(async()=>await graph.getByRole('button',{name:'导出 PNG',exact:true}).isEnabled(),12000);
    } catch(error) {
      console.log(await page.evaluate(()=>({saved:window.__realFixtureExports.length,status:document.querySelector('.export-status')?.textContent,alerts:[...document.querySelectorAll('.network-view [role=alert]')].map(e=>e.textContent),buttons:[...document.querySelectorAll('.network-toolbar button')].map(e=>e.textContent)})));
      throw error;
    }
    assert.equal(await graph.getByRole('alert').count(),0,await graph.innerText());
    const saved=await page.evaluate(()=>window.__realFixtureExports.at(-1));
    assert.equal(await page.evaluate(()=>window.__realFixtureExports.length),count+1);
    assert.equal(saved.width,Math.ceil(bounds.width));
    assert.equal(saved.height,Math.ceil(bounds.height));
    console.log(JSON.stringify({universe:entry.universe,clustered,mechanics:entry.preview.mechanics.length,...bounds,pngWidth:saved.width,pngHeight:saved.height}));
   }
   assert.deepEqual(errors,[]);await page.close();
  }
 } finally {await browser?.close();server.kill();bridge.close();}
})().catch(e=>{console.error(e);process.exitCode=1});
