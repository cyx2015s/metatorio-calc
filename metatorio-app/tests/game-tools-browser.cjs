// Uses the actual discovery and game commands for a native author. The
// in-process companion picker and stale reads are covered by game_document.rs.
const assert = require('node:assert/strict');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');

const root = path.resolve(__dirname, '../..');
const cli = process.env.METATORIO_HEADLESS || path.join(root, 'target/debug',
  process.platform === 'win32' ? 'metatorio-headless.exe' : 'metatorio-headless');
function run(args, input) {
  const env = {...process.env};
  delete env.METATORIO_PROVIDERS;
  const proc = spawnSync(cli, args, { input, env, encoding: 'utf8', windowsHide: true, timeout: 20000 });
  if (proc.error) throw proc.error;
  if (proc.status) throw new Error(proc.stderr);
  return proc.stdout;
}

async function verifyGameTools(browser, url) {
  const page = await browser.newPage({ viewport: {width: 1420, height: 910} });
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', e => errors.push(String(e)));
  const games = JSON.parse(run(['games'])).games;
  const foundry = games.find(g => g.id === 'foundry');
  assert(foundry?.document);
  const empty = {type:'object',additionalProperties:false};
  const cap = {id:'read',label:'称重',description:'实际称量',input_schema:empty,
    providers:[{id:'scale',label:'天平',description:'逐份'}],default_provider:null,unavailable:null};
  games.push({id:'weigh',label:'秤',description:'第三方原生文档',document:{
    data:'砝码',selection_schema:{type:'object',properties:{piece:{type:'integer'}}},solve_schema:empty},
    capabilities:[cap,{...cap,id:'off',label:'失效功能',unavailable:'缺少天平'},
      {...cap,id:'protocol',label:'内部能力',input_schema:null}]});
  await seed(page,3);
  const opened = [], requests = [], released = [], canceled = [];
  await page.exposeFunction('gameBridge', async (cmd, args) => {
    if (cmd === 'game_capabilities') return games;
    if (cmd === 'open_game_document') {
      const session = String(opened.push(args));
      return {session,data_name:args.game === 'weigh' ? 'weight.dat' : null};
    }
    if (cmd === 'close_game_document') { released.push(args.session); return null; }
    if (cmd === 'cancel_analysis') { canceled.push(args.runId); return null; }
    requests.push(args);
    const doc = opened[Number(args.session)-1];
    if (doc.game === 'weigh') return '{"id":18446744073709551615}';
    return run(['game',doc.game,'-','--selection',doc.selection,'--input',args.input,
      ...(args.capability ? ['--capability',args.capability] : []),
      ...(args.provider ? ['--provider',args.provider] : [])],doc.document);
  });
  await page.addInitScript(() => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (!['game_capabilities','open_game_document','close_game_document','query_game_document','cancel_analysis'].includes(cmd)) return invoke(cmd,args);
      const result = await window.gameBridge(cmd,args);
      if (cmd === 'query_game_document' && window.holdRead) {
        window.holdRead = false;
        await new Promise(resolve => {window.releaseRead = resolve;});
      }
      return result;
    };
  });
  await page.goto(url);
  await page.locator('.project-trigger').click();
  await page.getByRole('button',{name:'游戏工具…'}).click();
  const dialog = page.getByRole('dialog',{name:'游戏工具'});
  const button = name => dialog.getByRole('button',{name, exact:true});
  const loader = dialog.getByLabel('游戏加载器');
  const operation = dialog.getByLabel('运行功能');
  const answer = dialog.getByLabel('原始运行结果');
  await loader.selectOption('foundry');
  const file = dialog.getByLabel('选择原生文档');
  await file.setInputFiles({name:'bad.txt',mimeType:'text/plain',buffer:Buffer.from([0xff])});
  await dialog.getByRole('alert').getByText(/UTF-8/).waitFor();
  await file.setInputFiles(path.join(root, 'crates/metatorio-foundry/fixtures/brass-oriented.json'));
  await dialog.getByText('brass-oriented.json',{exact:true}).waitFor();
  await button('打开文档').click();
  await button('运行基础求解').click();
  await dialog.getByRole('alert').waitFor();
  await dialog.getByRole('checkbox').check();
  await button('运行基础求解').click();
  assert.ok(Math.abs(JSON.parse(await answer.inputValue()).result.answer.cost - 625) < 1e-6);
  const tool = foundry.capabilities.find(c => c.id === 'pricing') ?? foundry.capabilities.find(c => c.id === 'export');
  await operation.selectOption(tool.id);
  await dialog.getByLabel('功能实现').selectOption(tool.default_provider);
  assert.equal(await dialog.getByRole('checkbox').isChecked(),false);
  await dialog.getByRole('checkbox').check();
  await button('运行'+tool.label).click();
  assert.equal(JSON.parse(await answer.inputValue()).provider,tool.default_provider);
  assert.equal(opened.length,1);
  await button('更换文档或范围').click();
  await loader.selectOption('weigh');
  await dialog.getByLabel('piece').fill('18446744073709551614');
  await button('选择配套数据并打开…').click();
  await dialog.getByText(/weight\.dat/).waitFor();
  assert.match(opened[1].selection,/18446744073709551614/);
  assert.equal(await operation.locator('option[value="protocol"]').count(),0);
  await operation.selectOption('off');
  assert.ok(await button('运行失效功能').isDisabled());
  await operation.selectOption('read');
  assert.ok(await button('运行称重').isDisabled());
  await dialog.getByLabel('功能实现').selectOption('scale');
  await page.setViewportSize({width:440,height:720});
  await button('运行称重').click();
  assert.equal(await answer.inputValue(),'{"id":18446744073709551615}');
  assert.equal(requests.at(-1).provider,'scale');
  assert.ok(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
  await page.evaluate(()=>{ window.holdRead = true; });
  await button('运行称重').click();
  await page.waitForFunction(()=>!!window.releaseRead);
  await button('取消任务').click();
  await waitFor(()=>canceled.includes(requests.at(-1).runId));
  await page.evaluate(()=>window.releaseRead());
  await operation.selectOption('');
  assert.equal(await answer.count(),0);
  await button('运行基础求解').click();
  await answer.waitFor();
  assert.equal(requests.at(-1).capability,null);
  assert.equal(requests.at(-1).provider,null);
  await page.keyboard.press('Escape');
  await dialog.waitFor({state:'detached'});
  await waitFor(()=>released.length===2);
  assert.deepEqual(released,['1','2']);
  assert.deepEqual(errors,[]);
  await page.close();
}

module.exports = {verifyGameTools};
if (require.main===module) {
  withBrowser({port:Number(process.env.UI_TEST_PORT||5498)}, verifyGameTools)
    .then(()=>console.log('Native documents, explicit/disabled providers, exact IDs, cancellation and independent game tools passed.'))
    .catch(e=>{console.error(e);process.exitCode=1;});
}
