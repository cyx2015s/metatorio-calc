const {withBrowser} = require('./browser-harness.cjs');
const {seed} = require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

// The same control is used in local rows of either workspace. A launch
// consumes an entire rocket. A silo type has no editable item quality.
withBrowser({port:Number(process.env.UI_TEST_PORT || 5382)}, async (browser,url) => {
  const page = await browser.newPage({viewport:{width:1360,height:860}});
  const errors = [];
  page.on('pageerror',error => errors.push(error.message));
  await seed(page,1);
  await page.addInitScript(() => {
    const doc = window.__layoutDocument;
    doc.schema_version = 7;
    const row = doc.projects[0].factories[0].mechanics[0];
    row.mechanic = {type:'item-launch', item:{id:'iron-plate',quality:'normal'},launch:'weight'};
    window.__launches = [];
    let revision = 0;
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd,args={}) => {
      if (cmd === 'mechanic_options' && args.field === 'launch-silo') {
        if (args.mechanic !== row.id || args.request.revision !== revision) throw Error('stale launch picker');
        return {kind:'launch-silo',names:['small','large']};
      }
      const result = await invoke(cmd,args);
      if (cmd === 'dispatch') {
        const edit = args.message.action?.action?.mechanic;
        if (edit && 'set-launch' in edit.action) {
          if (edit.mechanic !== row.id) throw Error('wrong mechanism');
          window.__launches.push(edit.action);
          row.mechanic.launch = edit.action['set-launch'];
          result.revision = ++revision;
        }
      }
      if (cmd === 'sync_document') result.revision = revision;
      return result;
    };
  });
  await page.goto(url);
  const menu = page.locator('.mech-card .settings-button');
  await menu.filter({hasText:'按重量'}).click();
  const dialog = page.getByRole('dialog',{name:'发射设置'});
  const choose = name => dialog.getByRole('button',{name,exact:true});
  await choose('small').click();
  await menu.filter({hasText:'small'}).waitFor();
  await dialog.getByRole('button',{name:'small',pressed:true}).waitFor();
  await choose('按堆叠槽位').click();
  await menu.filter({hasText:'按槽位'}).waitFor();
  await choose('large').click();
  await menu.filter({hasText:'large'}).waitFor();
  await choose('按重量').click();
  await menu.filter({hasText:'按重量'}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.__launches),[
    {'set-launch':{silo:'small'}},{'set-launch':'slots'},
    {'set-launch':{silo:'large'}},{'set-launch':'weight'},
  ]);
  assert.deepEqual(errors,[]);
  console.log('One choice per rocket batch, with current picker and guarded edits');
}).catch(error => {console.error(error); process.exitCode=1;});
