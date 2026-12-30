// Browser/CLI round trip for .mactivity. Only IPC, asynchronous delivery and
// the explicitly marked compatibility/error injections and compact adapter are simulated.
const assert = require('node:assert/strict');
const {displayedCost} = require('./activity-result.cjs');
const {spawnSync} = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');

const root = path.resolve(__dirname, '../..');
const cli = process.env.METATORIO_HEADLESS || path.join(root, 'target/debug',
  process.platform === 'win32' ? 'metatorio-headless.exe' : 'metatorio-headless');
const mill = name => path.join(root, 'example/extensions/twin-mill', name);
const text = name => fs.readFileSync(mill(name), 'utf8');
const input = '\uFEFF \r\n' + text('order.json').replace(/\r?\n/g, '\r\n')
  .replace(/"water_mB_s":\s*50/, '"water_mB_s":50.00e0') + '  \r\n';
const base = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => key.toUpperCase() !== 'METATORIO_LUA_ADAPTERS'));
const configured = manifest => ({...base, METATORIO_LUA_ADAPTERS:manifest});

function runCli(program, env, args, input) {
  const run = spawnSync(program, ['activities', ...args], {env, input, encoding:'utf8', windowsHide:true});
  if (run.error) throw run.error;
  if (run.status !== 0) {
    const {code, message} = JSON.parse(run.stderr.trim().split('\n').at(-1));
    throw Error('[' + code + '] ' + message);
  }
  // --set writes the exact native document, without a framing newline.
  // Strip only the framing of JSON replies and keep the source opaque.
  return args.includes('--set') ? run.stdout : run.stdout.replace(/\r?\n$/, '');
}

function bridge(env, command, a, program = cli) {
  const invoke = (args, input) => runCli(program, env, args, input);
  const call = (args, input) => JSON.parse(invoke(args, input));
  if (command === 'activity_loaders') return call(['--list-loaders']);
  if (command === 'inspect_activity_project') return call(['-', '--unpack', 'recovery'], a.json);
  const args = ['-', '--loader', a.loader];
  if (command === 'prepare_activity_file') {
    assert.equal(a.output, 'project');
    assert.ok(a.expectedRevision);
    return invoke([...args, '--pack', '--expect-revision', a.expectedRevision], a.document);
  }
  if (command === 'configure_activity') {
    const fields = json => call([...args, '--fields'], json);
    if (!a.changes.length) return {fields:fields(a.json), document:null, preview:null};
    const document = invoke([...args, ...a.changes.flatMap(c => ['--set', c.id + '=' + c.value])], a.json);
    return {document, fields:fields(document), preview:call([...args,'--preview'], document)};
  }
  assert.equal(command, 'evaluate_activity_catalog');
  if (a.expectedRevision) args.push('--expect-revision', a.expectedRevision);
  if (a.request === 'preview') args.push('--preview');
  else {
    args.push('--solver',a.request.full.solver,'--export=attached');
    if (a.request.full.allow_approximate) args.push('--allow-approximate');
  }
  return call(args, a.json);
}

// Same preset grammar as the native workbench test. Only the custom
// text loader/editor is simulated. The CLI previews, freezes and solves
// the compiled loom catalog. It must never parse native text as JSON.
function compactBridge(command,a) {
  if (command === 'activity_loaders') return [
    ...bridge(base,command,a),
    {id:'compact',label:'Compact',description:'Preset overrides',editable:true,is_default:false},
  ];
  assert.equal(a.loader,'compact');
  const text = command === 'prepare_activity_file' ? a.document : a.json;
  assert.ok(text === '' || text === 'short', 'native source must be a string, even when empty');
  const {catalog} = JSON.parse(fs.readFileSync(path.join(root,'example/extensions/weaving.mactivity'),'utf8'));
  const compiled = source => {
    catalog.rows.find(row => row.id === 'ribbon').bound.equal = source === '' ? 8 : 7;
    return JSON.stringify(catalog);
  };
  if (command === 'configure_activity') {
    const edited = a.changes.length > 0;
    const value = edited ? a.changes[0].value : text === '' ? '8' : '7';
    if (edited) assert.deepEqual(a.changes, [{id:'length',value}]);
    assert.ok(value === '7' || value === '8');
    const fields = [{id:'length',label:'Length',value,kind:{number:{unit:'m/h'}}}];
    if (!edited) return {fields,document:null,preview:null};
    const document = value === '8' ? '' : 'short';
    const preview = bridge(base,'evaluate_activity_catalog',
      {loader:'catalog',json:compiled(document),request:'preview'});
    return {fields,document,preview};
  }
  if (command === 'prepare_activity_file') {
    assert.equal(a.output,'catalog');
    assert.ok(a.expectedRevision);
    return runCli(cli,base,['-','--freeze','--expect-revision',a.expectedRevision],compiled(text));
  }
  assert.equal(command,'evaluate_activity_catalog');
  return bridge(base,command,{...a,loader:'catalog',json:compiled(text)});
}

withBrowser({port:Number(process.env.UI_TEST_PORT || 5270)}, async (browser, url) => {
  const page = await browser.newPage({viewport:{width:1240, height:900}});
  page.setDefaultTimeout(12000);
  const errors = [], downloads = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('download', d => downloads.push(d.suggestedFilename()));
  await seed(page,1);

  // Same loader ID, changed definition, identical math. A revision of the
  // original LP alone cannot determine native compatibility.
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'metatorio-adapter-'));
  const local = name => path.join(tmp, name);
  const matching = configured(mill('adapter.json'));
  const environments = {
    matching, missing:base, weaving:base, changed:configured(local('adapter.json')),
    broken:configured(local('absent.json')), unpinned:matching,
  };
  const dialog = page.getByRole('dialog', {name:'外部生产模型'});
  const confirm = page.getByRole('dialog', {name:'确认舍弃更改'});
  const button = name => dialog.getByRole('button', {name, exact:true});
  const decide = async name => {
    await confirm.getByRole('button', {name, exact:true}).click();
    await confirm.waitFor({state:'detached'});
  };
  const loader = dialog.getByLabel('模型加载器');
  const checks = dialog.getByRole('region', {name:'核对产线工程包'});
  const preview = dialog.getByRole('region', {name:'模型说明'});
  const solved = dialog.getByRole('region', {name:'求解结果'});
  const form = dialog.getByRole('region', {name:'模型参数'});
  const consent = dialog.getByRole('checkbox');
  const field = id => form.locator('[data-parameter="' + id + '"]');
  const calls = () => page.evaluate(() => window.projectFixture.calls);
  const open = async mode => {
    await page.goto(url + '?' + mode, {timeout:90000});
    await page.locator('.project-trigger').click({timeout:90000});
    await page.getByRole('button', {name:'外部生产模型…', exact:true}).click();
    if (mode === 'broken') await button('重试获取加载器').waitFor();
    else await loader.waitFor();
  };
  const upload = (bytes, name = 'mill.mactivity', label = '产线工程包文件') =>
    dialog.getByLabel(label).setInputFiles({name, mimeType:'application/octet-stream', buffer:Buffer.from(bytes)});
  const download = async (action, expected) => {
    const pending = page.waitForEvent('download');
    await button(action).click();
    const file = await pending;
    assert.equal(file.suggestedFilename(), expected);
    return fs.readFileSync(await file.path(), 'utf8');
  };
  const save = () => download('下载工程包','metatorio-project.mactivity');
  const hold = () => page.evaluate(() => { window.projectFixture.hold = true; });
  const pending = () => page.waitForFunction(() => !!window.projectFixture.release);
  const release = async () => {
    const id = (await calls()).at(-1).args.runId;
    await page.waitForFunction(id => window.projectFixture.cancelled.includes(id), id);
    await page.evaluate(async () => {
      const fixture = window.projectFixture;
      fixture.release();
      fixture.release = null;
      await new Promise(requestAnimationFrame);
    });
  };
  const solve = async cost => {
    await button('求解').click();
    await solved.waitFor();
    const actual = await displayedCost(dialog, solved);
    assert.ok(Math.abs(actual - cost) < 1e-6, actual + ' != ' + cost);
  };
  const inspect = async (project, message) => {
    const count = (await calls()).length;
    await upload(project);
    await checks.getByText(message, {exact:true}).waitFor();
    const after = await calls();
    assert.equal(after.length,count+1, 'inspection must not request evaluation, fields or solving');
    assert.equal(after.at(-1).command,'inspect_activity_project');
    assert.equal(after.at(-1).args.json,project);
  };

  try {
    fs.copyFileSync(mill('mill.lua'),local('mill.lua'));
    fs.copyFileSync(mill('order.json'),local('order.json'));
    fs.writeFileSync(local('adapter.json'), text('adapter.json').replace('双电网矿磨', '双电网矿磨新版'), {flag:'wx'});
    await page.exposeFunction('projectBridge', (mode, command, a) => {
      const program = mode === 'weaving' ? process.env.METATORIO_WEAVING_HEADLESS : cli;
      try {
        return {value:mode === 'compact' ? compactBridge(command,a) : bridge(environments[mode],command,a,program)};
      }
      catch (e) { return {error:e.message}; }
    });
    await page.addInitScript(() => {
      localStorage.setItem('metatorio.firstRunGuide','done');
      window.__layoutDocument.projects = [];
      const state = window.projectFixture = {calls:[], cancelled:[], mode:location.search.slice(1)};
      const invoke = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = async (command,args = {}) => {
        if (command === 'cancel_analysis') { state.cancelled.push(args.runId); return; }
        if (!['activity_loaders', 'inspect_activity_project', 'prepare_activity_file',
            'configure_activity', 'evaluate_activity_catalog'].includes(command)) return invoke(command,args);
        state.calls.push({command, args:structuredClone(args)});
        const reply = await window.projectBridge(state.mode, command, args);
        if (state.hold) {
          state.hold = false;
          await new Promise(resolve => state.release = resolve);
        }
        if (reply.error) throw Error(reply.error);
        // Bundled adapters all provide revisions. Exercise a third-party
        // unpinned descriptor and a mismatched reply at the IPC boundary.
        if (command === 'inspect_activity_project' && state.mode === 'unpinned') {
          reply.value.state = 'unpinned';
          reply.value.adapter_revision = null;
        }
        if (command === 'evaluate_activity_catalog' && state.stale) {
          state.stale = false;
          reply.value.revision = 'stale';
        }
        return reply.value;
      };
    });

    await open('matching');
    await loader.selectOption('twin-mill');
    await upload(input, 'order.json', '生产模型文件');
    await preview.waitFor();
    await solve(30);
    const exact = await save();
    const pack = (await calls()).at(-1);
    assert.equal(pack.command, 'prepare_activity_file');
    assert.equal(pack.args.output, 'project');
    assert.equal(pack.args.document, input);
    const recovered = bridge(matching,'inspect_activity_project',{json:exact});
    assert.equal(recovered.state,'matching');
    assert.equal(recovered.source,input);
    assert.equal(recovered.revision,pack.args.expectedRevision);
    const archive = '\uFEFF \r\n' + exact + ' \r\n';
    await hold();
    const before = downloads.length;
    await button('下载工程包').click();
    await pending();
    await button('取消').click();
    await release();
    assert.equal(downloads.length,before, 'cancelled pack must not start a download');

    await button('调整参数…').click();
    await field('/target/per_second').fill('17.50');
    await upload(archive.replace('north','south'));
    await dialog.getByRole('alert').filter({hasText:'invalid-project'}).waitFor();
    assert.equal(await checks.count(),0);
    assert.equal(await field('/target/per_second').inputValue(),'17.50');
    await hold();
    await upload(archive);
    await pending();
    await button('取消').click();
    await release();
    assert.equal(await checks.count(),0);
    assert.equal(await field('/target/per_second').inputValue(),'17.50');

    // A native OS file filter can be overridden. The JSON picker must
    // still route this file to inspection, not the selected script.
    const n = (await calls()).length;
    await upload(archive, 'manual.MACTIVITY','生产模型文件');
    await checks.waitFor();
    assert.equal((await calls()).length,n+1);
    assert.equal((await calls()).at(-1).command,'inspect_activity_project');
    assert.equal(await download('下载原文','metatorio-original.json'), input);
    assert.equal(await download('下载冻结目录','metatorio-catalog.json'),recovered.catalog);
    await hold();
    await button('载入原文').click();
    await pending();
    await button('取消打开').click();
    await release();
    assert.equal(await field('/target/per_second').inputValue(),'17.50');

    await inspect(archive,'原加载器版本匹配');
    await page.evaluate(() => { window.projectFixture.stale = true; });
    await button('载入原文').click();
    await dialog.getByRole('alert').filter({hasText:'版本不一致'}).waitFor();
    assert.equal(await button('尝试修复参数…').count(),0);
    assert.equal(await preview.count(),0);
    await button('载入原文').click();
    await decide('取消');
    await button('取消打开').click();
    assert.equal(await field('/target/per_second').inputValue(),'17.50');
    await inspect(archive,'原加载器版本匹配');
    await button('载入原文').click();
    await decide('舍弃并替换');
    await preview.waitFor();
    assert.equal(await loader.inputValue(),'twin-mill');
    assert.ok(await button('撤销参数').isDisabled());
    const native = (await calls()).at(-1).args;
    assert.equal(native.json,input);
    assert.equal(native.loader,'twin-mill');
    assert.equal(native.request,'preview');
    assert.equal(native.expectedRevision,recovered.revision);
    await solve(30);

    await button('调整参数…').click();
    await field('/mills/wet/grid').selectOption('blue');
    await field('/treatment').selectOption('recover');
    await button('应用并预览').click();
    await consent.check();
    await solve(24);
    const approximate = await save();
    const modified = bridge(matching,'inspect_activity_project',{json:approximate});
    assert.equal(JSON.parse(modified.source).treatment,'recover');
    assert.notEqual(modified.revision,recovered.revision);
    assert.equal(modified.source,(await calls()).at(-1).args.document);
    await button('关闭外部生产模型').click();
    await decide('舍弃并关闭');

    for (const [mode,message] of [['missing','未安装原加载器'], ['changed','原加载器版本已变化'],
        ['unpinned','无法核对原加载器版本'], ['broken','未安装原加载器']]) {
      await open(mode);
      const project = '\uFEFF \r\n' + approximate + '\r\n';
      await inspect(project,message);
      assert.equal(await button('载入原文').count(),0);
      assert.equal(await download('下载原文','metatorio-original.json'),modified.source);
      assert.equal(await download('下载冻结目录','metatorio-catalog.json'),modified.catalog);
      await button('载入冻结目录').click();
      await preview.waitFor();
      if (mode === 'broken') {
        assert.equal(await loader.count(), 0);
        await dialog.getByText(/扩展列表不可用。仍可用内置解析器/).waitFor();
      } else assert.equal(await loader.inputValue(),'catalog');
      assert.equal(await button('调整参数…').count(),0);
      assert.equal(await button('尝试修复参数…').count(),0);
      const replay = (await calls()).at(-1).args;
      assert.equal(replay.json,modified.catalog);
      assert.equal(replay.expectedRevision,modified.revision);
      assert.ok(!await consent.isChecked() && await button('求解').isDisabled());
      await consent.check();
      await solve(24);
      assert.equal(await download('下载工程包原文','metatorio-original.json'),modified.source);
      assert.equal(await save(),project,'frozen replay must preserve the original package bytes');
      assert.deepEqual((await calls()).map(c => c.command), ['activity_loaders','inspect_activity_project',
        'evaluate_activity_catalog','evaluate_activity_catalog']);
      assert.ok((await calls()).slice(2).every(c => c.args.loader === 'catalog'));
      if (mode === 'broken') {
        assert.ok(await button('打开活动目录…').isEnabled());
        const chosen = page.waitForEvent('filechooser');
        await button('打开活动目录…').click();
        await (await chosen).setFiles({
          name:'detached.json', mimeType:'application/json', buffer:Buffer.from(modified.catalog)
        });
        await dialog.getByText('detached.json', {exact:true}).waitFor();
        const request = (await calls()).at(-1).args;
        assert.equal(request.loader,'catalog');
        assert.equal(request.expectedRevision,null);
        assert.equal(request.json,modified.catalog);
        assert.ok(!await consent.isChecked() && await button('求解').isDisabled());
        await consent.check();
        await solve(24);
      }
    }
    // Fixed artifact from another host, whose editor writes plain text.
    // The reader must not deserialize this application's source as JSON.
    await open('missing');
    const weaving = fs.readFileSync(path.join(root,'example/extensions/weaving.mactivity'),'utf8');
    await inspect(weaving,'未安装原加载器');
    assert.equal(await button('载入原文').count(),0);
    assert.equal(await download('下载原文','metatorio-original.txt'),'ribbon 8');
    await button('载入冻结目录').click();
    await preview.waitFor();
    assert.equal(await loader.inputValue(),'catalog');
    assert.equal(await button('调整参数…').count(),0);
    await solve(13);
    assert.equal(await download('下载工程包原文','metatorio-original.txt'),'ribbon 8');
    assert.equal(await save(),weaving);

    // A valid zero-byte source must survive both a history lookup and
    // the writer's response. Null, in contrast, denotes no edited document.
    await open('compact');
    await loader.selectOption('compact');
    await upload('','compact.txt','生产模型文件');
    await preview.waitFor();
    await solve(13);
    const editPreset = async length => {
      await button('调整参数…').click();
      await field('length').fill(length);
      await button('应用并预览').click();
      await form.waitFor({state:'detached'});
    };
    await editPreset('7');
    await solve(11);
    await button('撤销参数').click();
    await button('重做参数').and(page.locator(':enabled')).waitFor();
    assert.equal(await download('下载副本','metatorio-model.txt'),'');
    await solve(13);
    await button('重做参数').click();
    await button('撤销参数').and(page.locator(':enabled')).waitFor();
    assert.equal(await download('下载副本','metatorio-model.txt'),'short');
    await editPreset('8');
    assert.equal(await download('下载副本','metatorio-model.txt'),'');
    const frozen = await download('下载活动目录','metatorio-catalog.json');
    assert.equal((await calls()).at(-1).args.document,'');
    assert.equal(JSON.parse(frozen).rows.find(r => r.id === 'ribbon').bound.equal,8);
    await open('missing');
    await upload(frozen,'frozen.json','生产模型文件');
    await preview.waitFor();
    await solve(13);

    // Optionally pair the default binary with an independent build that
    // registers examples/weaving.rs. Exercise the same UI in both hosts.
    if (process.env.METATORIO_WEAVING_HEADLESS) {
      await open('weaving');
      await loader.selectOption('weaving');
      const picker = dialog.getByLabel('生产模型文件');
      assert.ok(!await picker.getAttribute('accept'), 'custom extensions must be selectable');
      await upload('ribbon 7', 'order.ribbon', '生产模型文件');
      await preview.waitFor();
      await solve(11);
      await button('调整参数…').click();
      await field('length').fill('8');
      await button('应用并预览').click();
      await form.waitFor({state:'detached'});
      assert.equal(await download('下载副本','metatorio-model.txt'),'ribbon 8');
      await solve(13);
      // The fixture was written by the CLI. Repacking uses the IPC
      // representation without the CLI's trailing line terminator.
      const repacked = await save();
      assert.equal(repacked + (weaving.endsWith('\r\n') ? '\r\n' : '\n'),weaving);
      await button('撤销参数').click();
      await button('重做参数').and(page.locator(':enabled')).waitFor();
      assert.equal(await download('下载副本','metatorio-model.txt'),'ribbon 7');
      await solve(11);
      await button('重做参数').click();
      await button('撤销参数').and(page.locator(':enabled')).waitFor();
      assert.equal(await save(),repacked);
      await open('weaving');
      await upload(weaving);
      await button('载入原文').click();
      await preview.waitFor();
      assert.equal(await loader.inputValue(),'weaving');
      await solve(13);
      assert.equal(await save(),repacked);
      console.log('ok: external text loader, edit/undo/redo, reopen source, byte-exact project');
    }
    assert.deepEqual(errors,[]);
    console.log('ok: .mactivity round trip, matching/changed/missing/broken, unpinned UI, recovery and cancellation');
  } catch (e) {
    if (await dialog.count()) console.error((await dialog.innerText()).slice(0,2200));
    throw e;
  } finally {
    for (const file of ['mill.lua','order.json','adapter.json']) fs.rmSync(local(file), {force:true});
    fs.rmdirSync(tmp);
  }
}).catch(e => { console.error(e); process.exitCode=1; });
