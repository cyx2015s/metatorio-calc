const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({port:Number(process.env.UI_TEST_PORT || 5376)}, async (browser,url) => {
  const page = await browser.newPage({viewport:{width:1600,height:1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await seed(page,1);
  await page.addInitScript(() => {
    const project = window.__layoutDocument.projects[0];
    const planet = name => ({kind:'planet',name});
    const a = planet('nauvis'), b = planet('fulgora');
    const plate = {Item:{id:'iron-plate',quality:'normal'}};
    const heat = temperature => ({HeatAt:{temperature}});
    const local = (id,location) => ({id, enabled:true, location,
      mechanic:structuredClone(project.scopes[0].mechanics[0].mechanic),
    });
    const u = {id:7, discover_sites:true, settings:{planet:null,surface:null},name:'分站供能', strict_source:false,strict_sink:false,
      mechanics:[local(101,a),local(102,b)],
      external_inputs:[{id:201,location:b,flow:'Electricity',penalty:12e-6},
        {id:204,location:b,flow:plate,penalty:1}],
      targets:[{id:202,location:a,flow:'Electricity',amount:1e6},
        {id:203,location:b,flow:'Electricity',amount:-5e5}],target_expressions:[]};
    project.scopes.push(u);
    const original = window.__TAURI_INTERNALS__.invoke;
    const net = (location, flow, amount) => ({resource:{location,flow},amount});
    window.__TAURI_INTERNALS__.invoke = async (cmd,args={}) => {
      if (cmd === 'solve_scope' && args.target === 7) return {session:'browser',scope:u.id,project:1,revision:0,
        status:{status:'solved',cost:42,mechanics:u.mechanics.map(row=>({
          mechanic:row.id,location:row.location,amount:0.5,cost:4,
        })),flows:[
          net(a,'Electricity',1e6),net(b,'Electricity',-1e6),
          net(a,plate,-1e-20),net(b,plate,2e-20),
          net(a,heat(300),2e6),net(a,heat(300.00001),1e6),net(a,'HeatSupply',-3e6),
        ]},
        report:{
          boundary:[
            {role:'order',resource:{location:a,flow:'Electricity'},direct_target:1e6,amount:1e6},
            {role:'order',resource:{location:b,flow:'Electricity'},direct_target:-5e5,amount:-5e5},
            {role:'open_input',resource:{location:a,flow:plate},amount:-1e-20},
            {role:'surplus',resource:{location:b,flow:plate},amount:2e-20},
          ],
          supplies:[{resource:{location:b,flow:'Electricity'},amount:5e5,cost:6},
            {resource:{location:a,flow:'Heat'},amount:3e6,cost:7}],
          transfers:[{from:{location:a,flow:'HeatSupply'},to:{location:a,flow:heat(500)},amount:3e6}],
        },
      };
      if (cmd === 'mechanic_preview_batch' && args.request.scope === 7) {
        // Deliberately different from the physical net. Previews are estimates.
        return args.rows.map(([index,id]) => ({id, error:null, solar_balance:null,
          flows:[[{location:u.mechanics[index].location,flow:'Electricity'},id===101 ? 8e6 : -6e6]]}));
      }
      const result = await original(cmd,args);
      if (cmd === 'catalog_index') for (const name of ['nauvis','fulgora']) {
        result.entries.push({kind:'planet',name,localized_name:name,categories:[],
          group:'environment',subgroup:'planet',order:name});
      }
      return result;
    };
  });
  await page.goto(url);
  await page.getByRole('button',{name:'分站供能',exact:true}).click();
  const panel = page.locator('.solve-panel');
  await panel.locator('.metrics').getByText('1 MW / 1 MW',{exact:true}).waitFor();
  await panel.getByText('电 2 处 · 热 3 项',{exact:true}).waitFor();
  await panel.locator('.transactions').getByText('费用 6',{exact:true}).waitFor();
  // Fulgora consumes 1 MW. Half is purchased and half arrives as a negative order.
  await panel.locator('.transaction').filter({hasText:'fulgora'}).getByText('500 kW',{exact:true}).waitFor();
  const orders = panel.locator('.target-result');
  await orders.filter({hasText:'nauvis'}).getByText('实交 1 MW',{exact:true}).waitFor();
  await orders.filter({hasText:'fulgora'}).getByText('实交 −500 kW',{exact:true}).waitFor();
  await panel.locator('details').filter({hasText:'开放输入'}).getByText('−6.000e-19/min',{exact:true}).waitFor();
  await panel.locator('details').filter({hasText:'未处置盈余'}).getByText('1.200e-18/min',{exact:true}).waitFor();
  await panel.locator('.result-row').getByText('−6.000e-19/min',{exact:true}).waitFor();
  await panel.locator('.result-row').getByText('+1.200e-18/min',{exact:true}).waitFor();
  await panel.getByText('资源转换 · 1 项',{exact:true}).waitFor();
  await panel.getByRole('tab',{name:/^建筑清单/}).click();
  const bill = panel.locator('.bom-panel');
  const ports = bill.getByRole('group',{name:'求解净电力与热量'});
  await ports.waitFor();
  const rows = ports.locator('.bom-row');
  assert.equal(await rows.count(),5);
  for (const [label, rate] of [
    ['nauvis · 电力','+1 MW'], ['fulgora · 电力','−1 MW'],
    ['nauvis · 热量（300 ℃）','+2 MW'], ['nauvis · 热量（300.00001 ℃）','+1 MW'],
    ['nauvis · 外供热量（不限温度）','−3 MW'],
  ]) {
    const row = rows.filter({has:page.getByText(label,{exact:true})});
    assert.equal(await row.locator('.bom-ceil').innerText(),rate,label);
  }
  await bill.locator('.bom-stat').filter({hasText:'设备发电估算'}).getByText('4 MW',{exact:true}).waitFor();
  await bill.locator('.bom-stat').filter({hasText:'设备耗电估算'}).getByText('3 MW',{exact:true}).waitFor();
  // Both planets run half a machine. Each has a minimum of eight beacons
  // equipped with two modules. Coverage cannot cross planetary boundaries.
  await bill.getByText('~16 座',{exact:true}).waitFor();
  await bill.getByText('~32 个',{exact:true}).waitFor();
  await bill.getByRole('button',{name:'按地点分组'}).click();
  assert.equal(await bill.getByText('~8 座',{exact:true}).count(),2);
  assert.equal(await bill.getByText('~16 个',{exact:true}).count(),2);
  assert.equal(await rows.count(),5);
  assert.deepEqual(errors,[]);
  console.log('Energy ports and equipment estimates remain separate across locations and heat grades');
}).catch(error=>{ console.error(error); process.exitCode=1; });
