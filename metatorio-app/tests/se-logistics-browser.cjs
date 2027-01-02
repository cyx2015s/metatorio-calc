// A single project crosses the extension sheet, live production table,
// ordinary history and the solver. Run unchanged against a local SE dump.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const {withBrowser} = require("./browser-harness.cjs");
const {editSession} = require("./edit-session.cjs");

const prototypes=JSON.parse(fs.readFileSync(process.env.METATORIO_SE_DUMP ||
  path.resolve(__dirname,"../../plugins/space-exploration/example/dump.json"),"utf8"));
const project = {
  id:1, name:"轨道物流", settings:{solver:"highs",all_accessible:true,time_scale:"seconds"},
  scopes:[{id:2,name:"Nauvis",settings:{planet:"nauvis"},strict_source:true,strict_sink:false,
    external_inputs:[
      ...["iron-plate","se-cargo-rocket-section","se-space-capsule"].map((id,i)=>({
        id:i+3,flow:{flow:{Item:{id,quality:"normal"}}},penalty:1
      })),
      {id:6,flow:{flow:{Fluid:{name:"se-liquid-rocket-fuel",temperature:[25,25]}}},penalty:0.001},
    ]}]
};

withBrowser({port:Number(process.env.UI_TEST_PORT||5273)}, async (browser,url)=>{
  const page=await browser.newPage({viewport:{width:1480,height:960}});
  const errors=[];
  page.on("pageerror",error=>errors.push(String(error)));
  const image=async name=>{
    if(process.env.SE_SHOTS)await page.screenshot({path:path.join(process.env.SE_SHOTS,name+".png")});
  };
  try{
    await editSession(page,[project],{prototypes,solve:true,env:{
      ...process.env,
      METATORIO_TEST_PLUGIN_MANIFEST:path.resolve(__dirname,"../../example/extensions/py-turd/profile.json"),
    }});
    await page.goto(url);
    await page.evaluate(async()=>{window.editor=(await import("/src/lib/runtime/store.svelte.ts")).runtime;});
    const idle=()=>page.waitForFunction(()=>!window.editor.busy&&!window.editor.isSolvingCurrent);
    const click=(view,name)=>view.getByRole("button",{name,exact:true}).click();
    const panel=page.getByRole("dialog",{name:"太空探索物流"});
    await click(page,"管理计算器插件");
    const plugins=page.getByRole("dialog",{name:"计算器插件"});
    await click(plugins,"＋ 添加 Lua 清单…");
    const turd=plugins.getByRole("article",{name:"PyAlienLife · T.U.R.D."});
    await click(turd,"启用");
    await turd.getByText("重启后启用").waitFor();
    await image("plugins");
    await click(plugins,"撤回更改");
    await turd.waitFor({state:"hidden"});
    await click(plugins,"打开太空探索物流");
    if (process.env.METATORIO_SE_MAP) {
      await panel.getByLabel("选择星图文件").setInputFiles(process.env.METATORIO_SE_MAP);
    } else {
      await click(panel,"试用示例星图");
    }
    await panel.getByLabel("班次名称").fill("轨道补给");
    await panel.getByLabel("装货数量 1").fill("1000");
    const apply=panel.getByRole("button",{name:"应用并加入生产表"});
    await panel.getByText("命中着陆台",{exact:true}).waitFor();
    await image("quote");
    await apply.click();
    await panel.waitFor({state:"hidden"});
    await idle();
    const state=()=>page.evaluate(()=>({
      rows:window.editor.selectedScope.mechanics.length,
      attached:!!window.editor.selectedProject.process_plans,
    }));
    assert.deepEqual(await state(),{rows:1,attached:true});
    await page.evaluate(()=>window.editor.undo());
    assert.deepEqual(await state(),{rows:0,attached:false});
    await page.evaluate(()=>window.editor.redo());
    assert.deepEqual(await state(),{rows:1,attached:true});
    await page.waitForFunction(()=>window.editor.catalogIndex?.places?.length);
    await page.locator('[data-guide="manual"]').click();
    const add=page.getByRole('dialog',{name:'选择要添加的机制'});
    const logistics=add.locator('.mech-add-group').filter({hasText:'太空物流'});
    await logistics.getByRole("button",{name:/^太空探索物流 · /}).click();
    await add.locator(".choice").filter({hasText:"轨道补给"}).waitFor();
    assert.equal(await add.locator(".picker").getByLabel("设备", {exact:true}).count(),0);
    await image("menu");
    await page.keyboard.press("Escape");
    await add.waitFor({state:"hidden"});
    await page.evaluate(async()=>{
      const site=window.editor.catalogIndex.places.find(p=>p.title==="Nauvis Orbit");
      await window.editor.send({scope:"edit",action:{project:1,target:2,action:{
        target:{add:{amount:1,resource:{flow:{Item:{id:"iron-plate",quality:"normal"}},location:{kind:"custom",id:site.id}}}}
      }}});
    });
    await idle();
    const result=await page.evaluate(()=>window.editor.solve);
    assert.equal(result?.status?.status,"solved",JSON.stringify(result).slice(0,940));
    const used=result.report.supplies.find(s=>s.resource.flow.Item?.id==="iron-plate");
    assert.ok(used?.amount>1 && used.amount<1.1, JSON.stringify(result.report.supplies).slice(0,630));
    // Moving the default inventory moves the unpinned supply to orbit.
    // The route stays pinned to the ground. Undo must restore its losses.
    const sitePanel=page.locator("details.panel").filter({hasText:"环境与约束"});
    if (!await sitePanel.evaluate(n=>n.open)) await sitePanel.locator("summary").click();
    await click(sitePanel,"工厂默认地点");
    await page.locator('.location-choice[aria-label="Nauvis Orbit"]').click();
    await page.waitForFunction(()=>window.editor.defaultLocation?.kind==="custom");
    await idle();
    const moved=await page.evaluate(()=>window.editor.solve.report.supplies.find(s=>s.resource.flow.Item?.id==="iron-plate"));
    assert.equal(moved.resource.location.kind,"custom");
    assert.ok(Math.abs(moved.amount-1)<1e-8);
    await page.evaluate(()=>window.editor.undo());
    await idle();
    const restored=await page.evaluate(()=>window.editor.solve.report.supplies.find(s=>s.resource.flow.Item?.id==="iron-plate"));
    assert.ok(Math.abs(restored.amount-used.amount)<1e-8);

    await click(page,"编辑太空探索物流");
    assert.equal(await panel.getByLabel("装货数量 1").inputValue(),"1000");
    await click(panel,"投送炮");
    await panel.getByText("每发充能",{exact:true}).waitFor();
    await image("cannon");
    await click(panel,"太空电梯");
    await panel.getByText("下行回充",{exact:true}).waitFor();
    await image("elevator");
    await click(panel,"能量束");
    await panel.getByText("总电热效率",{exact:true}).waitFor();
    await image("beam");
    if (process.env.METATORIO_SE_MAP) {
      await click(panel,"联动箱");
      await panel.getByText("频道",{exact:true}).waitFor();
      await image("linked");
    }
    await click(panel,"关闭物流编辑器");
    await click(panel,"放弃修改");
    await idle();
    await image("table");
    const summary=page.locator(".solve-panel");
    await summary.getByRole("tab",{name:/^建筑清单/}).click();
    const stock=summary.getByRole("region",{name:"跨站收支"});
    await stock.getByText(/次\/s/).first().waitFor();
    await stock.getByText("Nauvis Orbit",{exact:true}).first().waitFor();
    const iron=stock.locator(".bom-row").filter({hasText:"iron-plate"});
    assert.equal(await iron.count(),2);
    await iron.filter({hasText:"Nauvis Orbit"}).getByText("+1/s",{exact:true}).waitFor();
    await image("summary");
    await summary.getByRole("tab",{name:/^流平衡/}).click();

    // Show the actual dependency before committing a restart. An in-flight
    // project keeps its installation while preferences for the next run change.
    await click(page,"管理计算器插件");
    const native=plugins.getByRole("article",{name:"太空探索物流"});
    await native.getByText(/轨道物流.*正在使用/).waitFor();
    await click(native,"停用");
    await native.getByText(/停用时无法计算/).waitFor();
    await image("required");
    await click(native,"撤回");
    await click(plugins,"完成");
    assert.deepEqual(await state(),{rows:1,attached:true});
    // This provider has no native rocket peer. The declared physical ports
    // must be enough for both receiving-site filtering and network layout.
    const places=page.getByRole("group",{name:"地点快速筛选"});
    const receive=places.getByRole("button",{name:/Nauvis Orbit/});
    await receive.click();
    await page.getByRole("button",{name:"编辑太空探索物流"}).waitFor();
    await click(page,"网络");
    await page.getByLabel("按地点聚类").check();
    const graph=page.getByRole("region",{name:"机制网络视图"});
    await graph.locator(".network-canvas").waitFor();
    await page.waitForFunction(()=>{
      const cy=document.querySelector(".network-canvas")?._cyreg?.cy;
      return cy?.nodes('[kind="location"]').length===2 && cy.edges().some(e=>e.source().parent().id()!==e.target().parent().id());
    });
    await image("network");
    assert.deepEqual(errors,[]);
    console.log("SE logistics: project, history, delivery and receiving-site network passed");
  }catch(error){
    await image("failed");
    console.error(errors,(await page.locator("body").innerText()).slice(-900));
    throw error;
  }finally{await page.close();}
});
