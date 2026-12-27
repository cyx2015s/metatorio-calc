// Optional extra stage of desktop-smoke.cjs. Run with METATORIO_TURD_OUTPUT
// from tests/factorio/turd.py and a release METATORIO_HEADLESS. Use only
// the private test application's context directory, never the user's cache.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {execFileSync} = require('node:child_process');

module.exports = async function testTurd({contexts, project, fixtures, withDesktop, click, attached, button}) {
  const out = process.env.METATORIO_TURD_OUTPUT;
  const manifest = path.join(fixtures, 'py-turd/profile.json');
  const capture = path.join(out, 'turd/unselected.json');
  const dump = path.join(out, 'data-raw-dump.json');
  const base = JSON.parse(fs.readFileSync(capture, 'utf8')).base_context;
  const cli = process.env.METATORIO_HEADLESS;
  const expected = path.join(path.dirname(project), 'scenario.json');
  const {context_id:derived} = JSON.parse(execFileSync(cli, [
    'profile', dump, '--compiler', manifest, '--capture', capture,
    '--set', 'metatorio-py-turd/incubator-upgrade=gs', '--output', expected,
  ], {encoding:'utf8', windowsHide:true, maxBuffer:16*1024*1024}));
  for (const id of [base, derived]) {
    assert.match(id, /^[0-9a-f]{16}$/);
    assert.ok(!fs.existsSync(path.join(contexts, id)));
  }
  const source = path.join(contexts, base);
  const copied = path.join(contexts, derived, 'data-raw-dump.json');
  const original = fs.readFileSync(project);
  fs.mkdirSync(source);
  fs.copyFileSync(dump, path.join(source, 'data-raw-dump.json'), fs.constants.COPYFILE_EXCL);
  fs.writeFileSync(path.join(source, 'context.json'), JSON.stringify({
    id:base, name:'Py Test', created_at:0,
  }), {flag:'wx'});
  const adapters = path.join(fixtures, 'twin-mill/adapter.json');
  const dialog = page => page.getByRole('dialog', {name:'游戏数据与上下文'});
  async function open(page, resume) {
    page.setDefaultTimeout(90000);
    await click(page.locator('[data-guide="data"]'));
    const root = dialog(page);
    const row = id => root.locator('.ctx-row').filter({has:page.locator('.ctx-meta').filter({hasText:id})});
    const copy = row(derived);
    if (!resume) {
      const src = row(base);
      await click(src.getByText('生成游戏采集命令'));
      await attached(src.locator('code').filter({hasText:'/metatorio-capture ' + base + ' my-save metatorio-py-turd'}));
      await src.getByLabel('为 Py Test 读取势力采集').setInputFiles(capture);
    } else {
      await click(button(copy, '改选…'));
    }
    const find = root.getByRole('searchbox', {name:'搜索规则'});
    await attached(find);
    await find.fill('incubator-upgrade', {force:true});
    await click(root.locator('.list button').filter({hasText:'incubator-upgrade'}));
    const gs = root.locator('.options button').filter({hasText:/\bgs\b/});
    if (!resume) await click(gs);
    await attached(gs.and(page.locator('[aria-pressed=true]')));
    await attached(root.getByText('已改选 1 / 64', {exact:true}));
    if (resume) {
      await click(button(root, '恢复全部采集值'));
      await attached(root.getByText('已改选 0 / 64', {exact:true}));
      await click(button(root, '返回'));
      const prompt = page.getByRole('dialog', {name:'放弃规则改动？'});
      await click(button(prompt, '取消'));
      await attached(root.getByText('已改选 0 / 64', {exact:true}));
      await click(button(root, '返回'));
      await click(button(prompt, '放弃改动'));
    } else {
      await click(button(root, '生成规则副本'));
      await attached(root.getByRole('status').filter({hasText:'规则副本已就绪'}));
    }
    await attached(button(copy, '改选…'));
    assert.equal(await copy.getByText('项目使用中', {exact:true}).count(), 0);
    assert.equal(await copy.getByText('全局激活', {exact:true}).count(), 0);
    await click(button(root, '关闭游戏数据'));
    assert.ok(fs.readFileSync(copied).equals(fs.readFileSync(expected)), 'WebView2 differs from CLI');
    assert.ok(fs.readFileSync(project).equals(original), 'project changed');
  }
  try {
    await withDesktop(adapters, page => open(page, false), manifest);
    await withDesktop(adapters, page => open(page, true), manifest);
    console.log('PASS: Py capture, real WebView2 edits, identical CLI output and restart replay', derived);
  } finally {
    // Both IDs were absent in a new per-test UUID directory. Remove only
    // the two known cache files and their empty parents.
    for (const id of [base, derived]) {
      const folder = path.join(contexts, id);
      if (!fs.existsSync(folder)) continue;
      for (const name of ['context.json', 'data-raw-dump.json']) {
        const file = path.join(folder, name);
        if (fs.existsSync(file)) fs.unlinkSync(file);
      }
      fs.rmdirSync(folder);
    }
  }
};
