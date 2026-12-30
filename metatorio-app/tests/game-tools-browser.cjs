// Uses the actual discovery and game commands for a native author. The
// in-process companion picker and stale reads are covered by game_document.rs.
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs/promises');
const { spawnSync } = require('node:child_process');
const { withBrowser, waitFor } = require('./browser-harness.cjs');
const { seed } = require('./mechanic-layout.cjs');
const { mockGameWindow } = require('./game-window.cjs');

const root = path.resolve(__dirname, '../..');
const cli = process.env.METATORIO_HEADLESS || path.join(root, 'target/debug',
  process.platform === 'win32' ? 'metatorio-headless.exe' : 'metatorio-headless');
function run(args, input, adapter) {
  const env = {...process.env};
  delete env.METATORIO_PROVIDERS;
  if (adapter) env.METATORIO_LUA_ADAPTERS = adapter;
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
  const mill = path.join(root, 'example/extensions/twin-mill');
  const adapter = path.join(mill, 'adapter.json');
  const games = JSON.parse(run(['games'],undefined,adapter)).games;
  const foundry = games.find(g => g.id === 'foundry');
  assert.equal(foundry?.document?.writable,true);
  const empty = {type:'object',additionalProperties:false};
  const cap = {id:'read',label:'称重',description:'实际称量',input_schema:empty,
    providers:[{id:'scale',label:'天平',description:'逐份'}],default_provider:null,unavailable:null};
  games.push({id:'weigh',label:'秤',description:'第三方原生文档',document:{
    writable:false,data:'砝码',selection_schema:{type:'object',properties:{piece:{type:'integer'}}},solve_schema:empty},
    capabilities:[cap,{...cap,id:'off',label:'失效功能',unavailable:'缺少天平'},
      {...cap,id:'protocol',label:'内部能力',input_schema:null}]});
  // A closed object can still have infinitely many legal keys.
  const readings = {...empty,patternProperties:{'^meter-':{type:'integer'}}};
  games.push({id:'meters',label:'计量表',description:'按编号校准',document:{
    writable:true,data:null,selection_schema:readings,solve_schema:{type:'object',
      properties:{unit:{type:'string'}},oneOf:[{required:['ratio']},{required:['offset']}]}},
    capabilities:[{...cap,id:'adjust',label:'校准',editor:true,default_provider:'scale',
      providers:[...cap.providers,{id:'batch',label:'批量',description:'按编号'}]}]});
  await seed(page,3);
  const opened = [], requests = [], released = [], canceled = [], edits = [];
  const calibration = '{"meter-9":18446744073709551615}';
  // Model only the in-memory host stack. The reader, editor, writer, schema
  // and solve are real registered providers, invoked through the binary.
  const companion = game => game === 'factorio'
    ? ['--data', path.join(root, 'example/extensions/purchases/dump.json')] : [];
  let history, session, cursor, serial = 0;
  function receipt(advance) {
    if (advance) session = String(++serial);
    return {session, modified: cursor !== 0, can_undo: cursor > 0, can_redo: cursor+1 < history.length,
      warnings: history[cursor].game === 'weigh' ? ['称量数据只供本次查询'] : history[cursor].warnings ?? [],
      data_name: history[cursor].game === 'weigh' ? 'weight.dat' : null};
  }
  await page.exposeFunction('gameBridge', async (cmd, args) => {
    if (cmd === 'game_capabilities') return games;
    if (cmd === 'open_game_document') {
      opened.push(args);
      // The real host shows reader notices before an edit. Ask the actual
      // reader for them without substituting a migrated copy for its input.
      const warnings = args.game === 'factorio'
        ? JSON.parse(run(['game-copy',args.game,'-','--selection',args.selection,...companion(args.game)],args.document)).warnings
        : [];
      history = [{...args,warnings}];
      cursor = 0;
      return receipt(true);
    }
    if (cmd === 'close_game_document') { released.push(args.session); return null; }
    if (cmd === 'cancel_analysis') { canceled.push(args.runId); return null; }
    assert.equal(args.session,session);
    const doc = history[cursor];
    const data = companion(doc.game);
    const reader = doc.game === 'catalog' ? adapter : undefined;
    if (cmd === 'edit_game_document') {
      const edit = args.edit;
      edits.push(edit);
      if (doc.game === 'meters' && edit.kind === 'apply') {
        if (edit.input !== calibration) return receipt(false);
        history.splice(++cursor,history.length,{...doc,document:edit.input});
        return receipt(true);
      }
      if (edit.kind === 'undo') cursor--;
      else if (edit.kind === 'redo') cursor++;
      else {
        const {saved,changed} = JSON.parse(run(['game-edit',doc.game,'-','--selection',doc.selection,...data,
          '--capability',edit.capability,'--input',edit.input,
          ...(edit.provider ? ['--provider',edit.provider] : [])],doc.document,reader));
        if (!changed) return receipt(false);
        history.splice(++cursor,history.length,{...doc,...saved});
      }
      return receipt(true);
    }
    if (cmd === 'save_game_document') {
      const {document,selection,warnings = []} = doc;
      return {document,selection,warnings};
    }
    requests.push(args);
    if (doc.game === 'weigh') return {raw:'{"id":18446744073709551615}', view:null};
    if (doc.game === 'meters') {
      if (!args.capability) return {raw:args.input, view:{facts:[],notes:[],tables:[],edits:[
        {game:'meters',capability:'adjust',provider:'scale',label:'校准读数',input:'{"piece":1}'},
        {game:'meters',capability:'adjust',provider:'batch',label:'校准读数',input:calibration},
      ]}};
      return {raw:JSON.stringify({result:args.provider === 'batch' ? readings :
        {type:'object',properties:{piece:{type:'integer'}}}}), view:null};
    }
    return JSON.parse(run(['game',doc.game,'-','--view','--selection',doc.selection,...data,'--input',args.input,
      ...(args.capability ? ['--capability',args.capability] : []),
      ...(args.provider ? ['--provider',args.provider] : [])],doc.document,reader));
  });
  await page.addInitScript(() => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (!['game_capabilities','open_game_document','close_game_document','query_game_document','edit_game_document','save_game_document','cancel_analysis'].includes(cmd)) return invoke(cmd,args);
      const result = await window.gameBridge(cmd,args);
      if (cmd === 'query_game_document' && window.holdRead) {
        window.holdRead = false;
        await new Promise(resolve => {window.releaseRead = resolve;});
      }
      if (cmd === 'edit_game_document' && window.holdWrite) {
        window.holdWrite = false;
        await new Promise(resolve => {window.releaseWrite = resolve;});
      }
      return result;
    };
  });
  await mockGameWindow(page);
  await page.goto(url, {timeout:60_000});
  await page.locator('.project-trigger').click();
  await page.getByRole('button',{name:'游戏文档…'}).click();
  const dialog = page.getByRole('region', {name:'游戏文档'});
  const button = name => dialog.getByRole('button',{name, exact:true});
  const loader = dialog.getByLabel('游戏加载器');
  const operation = dialog.getByLabel('运行功能');
  const answer = dialog.getByLabel('原始运行结果');
  async function receiptJSON() {
    await button('下载完整 JSON').waitFor();
    const toggle = button('原始 JSON');
    if (await toggle.count()) await toggle.click();
    return JSON.parse(await answer.inputValue());
  }
  await loader.selectOption('foundry');
  const file = dialog.getByLabel('选择原生文档');
  await file.setInputFiles({name:'bad.txt',mimeType:'text/plain',buffer:Buffer.from([0xff])});
  await dialog.getByRole('alert').filter({hasText:/UTF-8/}).waitFor();
  await file.setInputFiles(path.join(root, 'crates/metatorio-foundry/fixtures/brass-oriented.json'));
  await dialog.getByText('brass-oriented.json',{exact:true}).waitFor();
  await button('打开文档').click();
  await button('运行基础求解').click();
  await dialog.getByRole('alert').waitFor();
  await dialog.getByRole('checkbox').check();
  await button('运行基础求解').click();
  assert.ok(Math.abs((await receiptJSON()).result.answer.cost - 625) < 1e-6);
  const tool = foundry.capabilities.find(c => c.id === 'pricing') ?? foundry.capabilities.find(c => c.id === 'export');
  await operation.selectOption(tool.id);
  await dialog.getByLabel('功能实现').selectOption(tool.default_provider);
  assert.equal(await dialog.getByRole('checkbox').isChecked(),false);
  await dialog.getByRole('checkbox').check();
  await button('运行'+tool.label).click();
  assert.equal((await receiptJSON()).provider,tool.default_provider);
  assert.equal(opened.length,1);
  const edit = foundry.capabilities.find(c => c.id === 'parameters');
  assert.equal(edit.editor,true);
  await operation.selectOption(edit.id);
  const fields = dialog.locator('.output fieldset');
  // Object property order varies with the author's JSON serializer.
  const target = fields.locator('[data-field="target"] input[type=text]');
  const rotation = fields.locator('[data-field="orientation/mixer@1"] select');
  const apply = button('应用修改');
  const download = button('下载文档副本');
  await apply.waitFor();
  assert.equal(await target.inputValue(),'100');
  assert.equal(await rotation.inputValue(),'north');
  await target.fill('100.0');
  await apply.click();
  await dialog.getByText('参数没有变化',{exact:true}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{target:'100.0'});
  assert.ok(await button('撤销').isDisabled());
  await rotation.selectOption('mirror-east');
  await target.fill('-1');
  await apply.click();
  await dialog.getByRole('alert').waitFor();
  assert.ok(await download.isDisabled());
  assert.ok(await button('撤销').isDisabled());
  assert.equal(await rotation.inputValue(),'mirror-east');
  await operation.selectOption('');
  await button('继续编辑').click();
  assert.equal(await operation.inputValue(),edit.id);
  assert.equal(await target.inputValue(),'-1');
  await target.fill('100');
  await page.evaluate(() => { window.holdWrite = true; });
  await apply.click();
  await page.waitForFunction(() => !!window.releaseWrite);
  // The native commit has won, but the UI has not received its ticket yet.
  await page.evaluate(() => window.gameWindow.request());
  const exit = page.getByRole('dialog',{name:'确认退出'});
  assert.equal(await exit.count(),0);
  assert.deepEqual(await page.evaluate(() => window.gameWindow.events), ['listen']);
  await page.evaluate(() => window.releaseWrite());
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{'orientation/mixer@1':'mirror-east'});
  assert.equal(await rotation.inputValue(),'mirror-east');
  await target.fill('25');
  await button('撤销').click();
  await button('放弃修改').click();
  await dialog.getByText('已撤销',{exact:true}).waitFor();
  assert.equal(await rotation.inputValue(),'north');
  await button('重做').click();
  await dialog.getByText('已重做',{exact:true}).waitFor();
  assert.equal(await rotation.inputValue(),'mirror-east');
  const [copy] = await Promise.all([page.waitForEvent('download'), download.click()]);
  assert.equal(copy.suggestedFilename(),'brass-oriented-copy.json');
  const saved = JSON.parse(await fs.readFile(await copy.path(),'utf8'));
  assert.equal(saved.machines[0].footprint.orientation,'mirror-east');
  assert.equal(JSON.parse(opened[0].document).machines[0].footprint.orientation,'north');
  await operation.selectOption('');
  // Switching from editing to solving retains the modified document.
  await page.evaluate(() => window.gameWindow.request());
  await exit.getByRole('button',{name:'继续编辑'}).click();
  await dialog.getByRole('checkbox').check();
  await button('运行基础求解').click();
  assert.ok(Math.abs((await receiptJSON()).result.answer.cost - 625) < 1e-6);
  assert.equal(opened.length,1);
  const editedSession = session;
  await button('更换文档或范围').click();
  await button('放弃修改').click();
  await loader.selectOption('weigh');
  await dialog.getByLabel('piece').fill('18446744073709551614');
  await button('选择配套数据并打开…').click();
  await dialog.getByText(/weight\.dat/).waitFor();
  await dialog.getByRole('alert').filter({hasText:'称量数据只供本次查询'}).waitFor();
  assert.equal(await download.count(),0);
  assert.equal(await apply.count(),0);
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
  const weighSession = session;
  await button('更换文档或范围').click();
  await loader.selectOption('meters');
  const exact = '{"meter-2": 18446744073709551615}';
  await dialog.getByLabel('读取范围 JSON').fill(exact);
  await button('打开文档').click();
  const params = '{"unit":"kg", "ratio":1.1234567890123456789e-9}';
  await dialog.getByLabel('运行参数 JSON').fill(params);
  await button('运行基础求解').click();
  assert.equal(await answer.inputValue(),params);
  assert.equal(opened.at(-1).selection,exact);

  // Same caption, two providers. No default, guessing or JSON round trip.
  const offers = dialog.getByRole('group',{name:'建议修改'});
  assert.equal(await offers.getByRole('button').count(),2);
  await offers.getByRole('button',{name:/校准读数.*adjust\/scale/}).waitFor();
  const originalTicket = session;
  await offers.getByRole('button',{name:/校准读数.*adjust\/batch/}).click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.notEqual(session,originalTicket);
  assert.deepEqual(edits.at(-1),{kind:'apply',capability:'adjust',provider:'batch',input:calibration});
  assert.equal(await offers.count(),0);
  await button('撤销').click();
  await dialog.getByText('已撤销',{exact:true}).waitFor();
  assert.notEqual(session,originalTicket);
  assert.equal(await offers.count(),0);

  // Same document, same editor, different provider. The first form's
  // delayed reply must not replace the newer free-form JSON draft.
  await page.evaluate(()=>{ window.releaseRead = null; window.holdRead = true; });
  await operation.selectOption('adjust');
  await page.waitForFunction(()=>!!window.releaseRead);
  const late = requests.at(-1);
  await button('取消任务').click();
  await waitFor(()=>canceled.includes(late.runId));
  const provider = dialog.getByLabel('功能实现');
  await provider.selectOption('batch');
  const draft = fields.getByLabel('校准 JSON');
  await draft.fill(exact);
  await page.evaluate(()=>window.releaseRead());
  assert.ok(await download.isDisabled());
  await provider.selectOption('scale');
  await button('继续编辑').click();
  assert.equal(await provider.inputValue(),'batch');
  assert.equal(await draft.inputValue(),exact);
  await apply.click();
  await dialog.getByText('参数没有变化',{exact:true}).waitFor();
  assert.deepEqual(edits.at(-1),{kind:'apply',capability:'adjust',provider:'batch',input:exact});
  assert.equal(await draft.inputValue(),'{}');
  const metersSession = session;
  await button('更换文档或范围').click();

  // The Lua author retired two keys, including the empty string. Opening
  // a form must not choose replacements before the user repairs them.
  await loader.selectOption('catalog');
  const order = JSON.parse(await fs.readFile(path.join(mill,'order.json'),'utf8'));
  order.mills.wet.grid = '';
  order.treatment = 'legacy';
  await file.setInputFiles({name:'legacy.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(order))});
  await dialog.getByText('legacy.json',{exact:true}).waitFor();
  await dialog.locator('[data-field="loader"] select').selectOption('twin-mill');
  await button('打开文档').click();
  await operation.selectOption('parameters');
  const grid = fields.locator('[data-field="/mills/wet/grid"] select');
  const treatment = fields.locator('[data-field="/treatment"] select');
  const retired = 'option:checked:disabled';
  assert.match(await grid.locator(retired).textContent(),/已不可用.*""/);
  assert.match(await treatment.locator(retired).textContent(),/已不可用.*"legacy"/);
  await grid.selectOption('red');
  await button('还原湿磨机接线').click();
  assert.equal(await grid.locator(retired).count(),1);
  await treatment.selectOption('once');
  await apply.click();
  await dialog.getByRole('alert').filter({hasText:'不可用'}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{'/treatment':'once'});
  assert.equal(await treatment.inputValue(),'once');
  assert.ok(await button('撤销').isDisabled());
  await grid.selectOption('blue');
  await apply.click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{'/treatment':'once','/mills/wet/grid':'blue'});
  assert.equal(await grid.inputValue(),'blue');
  await button('撤销').click();
  await grid.locator(retired).waitFor({state:'attached'});
  const catalogSession = session;
  await button('更换文档或范围').click();
  await loader.selectOption('factorio');
  // A legacy ID exceeds the editor's safe range. Use only addresses
  // assigned by the reader and keep the input document intact.
  const source = '{"schema_version":2,"projects":[{"id":1,"factories":[{"id":2,"name":"装配","mechanics":[{"id":9007199254740993,"mechanic":{"type":"generator","temperature":165}}]}],"universes":[{"id":4,"name":"运输","mechanics":[{"id":5,"mechanic":{"type":"rocket-export","location":{"kind":"planet","name":"a"}}}]}]}]}';
  await file.setInputFiles({name:'review.metatorio',mimeType:'text/plain',buffer:Buffer.from(source)});
  await dialog.getByText('review.metatorio',{exact:true}).waitFor();
  await button('选择配套数据并打开…').click();
  const upgrade = dialog.getByRole('alert').filter({hasText:'format-upgrade'});
  await upgrade.waitFor();
  await operation.selectOption('review');
  const row = fields.locator('[data-field="row"] select');
  const status = fields.locator('[data-field="status"] select');
  const related = fields.locator('[data-field="related"] select');
  const note = fields.locator('[data-field="note"] input');
  const mode = fields.locator('[data-field="include-disabled"] select');
  const original = await row.locator('option:not([disabled])').first().getAttribute('value');
  assert.match(original,/^project\/1\/factory\/2\/row\/\d+$/);
  assert.doesNotMatch(original,/900719925474099[23]/);
  assert.equal(opened.at(-1).document,source);
  const peer = 'project/1/universe/4/row/5';
  assert.match(await related.locator('option').allTextContents().then(v => v.join(' ')),/运输/);
  await row.selectOption(original);
  await status.selectOption('pending');
  await related.selectOption(peer);
  await note.fill('复核卸货点');
  // A scope change is a separate transaction. Recover the full draft
  // after the provider rejects a mixed submission.
  await mode.selectOption('exclude');
  await apply.click();
  await dialog.getByRole('alert').filter({hasText:'须单独提交'}).waitFor();
  assert.equal(await note.inputValue(),'复核卸货点');
  assert.equal(await related.inputValue(),peer);
  await mode.selectOption('inherit');
  await apply.click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{row:original,status:'pending',note:'复核卸货点',related:peer});
  const title = () => row.locator('option:not([disabled])').first().textContent({timeout:6000});
  assert.match(await title(),/待复核.*universe\/4\/row\/5.*复核卸货点/);
  assert.ok(await fields.evaluate(n => n.scrollWidth <= n.clientWidth + 1));
  await button('撤销').click();
  await dialog.getByText('已撤销',{exact:true}).waitFor();
  assert.match(await title(),/未标记/);
  await button('重做').click();
  await dialog.getByText('已重做',{exact:true}).waitFor();
  assert.match(await title(),/待复核.*复核卸货点/);
  // The legacy source stays protected across edits and history jumps.
  // Even a download to a fresh filename requires explicit acknowledgement.
  await upgrade.waitFor();
  const downloads = [];
  page.on('download', file => downloads.push(file.suggestedFilename()));
  await download.click();
  const acknowledge = button('了解变更并下载副本');
  await acknowledge.waitFor();
  assert.deepEqual(downloads,[]);
  const [marked] = await Promise.all([page.waitForEvent('download'), acknowledge.click()]);
  assert.equal(marked.suggestedFilename(),'review-copy.metatorio');
  const project = JSON.parse(await fs.readFile(await marked.path(),'utf8')).projects[0];
  const mark = project.row_annotations.find(item => item.key === 'review.status@1');
  assert.deepEqual(JSON.parse(mark.json),{status:'pending',note:'复核卸货点'});
  assert.deepEqual(mark.links,[{target:{universe:4},mechanic:5,occurrence:0}]);

  // An absent key preserves existing information. An explicitly empty
  // value requests deletion. The same widget must support both.
  await related.selectOption('');
  await note.fill('临时备注');
  await note.fill('');
  assert.ok(await download.isDisabled());
  await button('还原关联行').click();
  await button('还原复核备注').click();
  assert.ok(await download.isEnabled());
  assert.equal(await related.locator('option:checked').textContent(),'请选择…');
  await button('用独立 JSON 草稿').click();
  assert.ok(await download.isEnabled());
  await fields.locator('textarea').fill('{"status":"reviewed","row":');
  assert.ok(await button('返回表单草稿').isDisabled());
  await apply.click();
  await dialog.getByRole('alert').filter({hasText:/EOF while parsing/}).waitFor();
  assert.equal(await fields.locator('textarea').inputValue(),'{"status":"reviewed","row":');
  await button('还原 JSON 草稿').click();
  await button('返回表单草稿').click();
  assert.ok(await download.isEnabled());
  await row.selectOption(original);
  await status.selectOption('reviewed');
  assert.ok(await button('用独立 JSON 草稿').isDisabled());
  await apply.click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{row:original,status:'reviewed'});
  assert.match(await title(),/已复核.*universe\/4\/row\/5.*复核卸货点/);
  await row.selectOption(original);
  await status.selectOption('pending');
  await related.selectOption('');
  await button('清空复核备注').click();
  await apply.click();
  await dialog.getByText('已应用修改',{exact:true}).waitFor();
  assert.deepEqual(JSON.parse(edits.at(-1).input),{row:original,status:'pending',related:'',note:''});
  assert.doesNotMatch(await title(),/→|复核卸货点/);
  await page.keyboard.press('Escape');
  await button('放弃修改').click();
  await dialog.waitFor({state:'detached'});
  await waitFor(()=>released.length===5);
  assert.deepEqual(downloads,['review-copy.metatorio']);
  assert.deepEqual(released,[editedSession,weighSession,metersSession,catalogSession,session]);
  assert.deepEqual(await page.evaluate(() => window.gameWindow.events), Array(4).fill(['listen','unlisten']).flat());
  assert.deepEqual(errors,[]);
  await page.close();
}

module.exports = {verifyGameTools, runGameCli:run};
if (require.main===module) {
  withBrowser({port:Number(process.env.UI_TEST_PORT||5498)}, verifyGameTools)
    .then(()=>console.log('Native documents, explicit/disabled providers, exact IDs, cancellation and independent game tools passed.'))
    .catch(e=>{console.error(e);process.exitCode=1;});
}
