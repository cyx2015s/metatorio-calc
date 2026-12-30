// Only rendering, catalog labels and unrelated commands use the layout fixture.
// Document deltas, prices, implicit sources and history come from one Rust host.
const {spawn} = require('node:child_process');
const {createInterface} = require('node:readline');
const path = require('node:path');
const {seed} = require('./mechanic-layout.cjs');

async function editSession(page, projects) {
  const binary = process.env.METATORIO_EDIT_SESSION;
  const child = spawn(binary || 'cargo', binary ? [] : [
    'run', '--quiet', '--locked', '-p', 'metatorio-shell', '--no-default-features',
    '--features', 'highs', '--example', 'edit_session',
  ], {cwd: path.resolve(__dirname, '../..'), windowsHide:true, stdio:['pipe','pipe','inherit']});
  page.once('close', () => child.stdin.end());
  let failure;
  child.on('error', error => { failure = error; });
  child.stdin.on('error', error => { failure = error; });
  const responses = createInterface({input:child.stdout, crlfDelay:Infinity})[Symbol.asyncIterator]();
  child.stdin.write(JSON.stringify(projects) + '\n');
  async function invoke(payload) {
    if (failure) throw failure;
    // FIFO writes and async iterator reads are paired before yielding. The UI
    // can submit a second edit with its original guard before the first returns.
    child.stdin.write(payload + '\n');
    const line = await responses.next();
    if (line.done) throw failure || Error('edit_session exited during ' + payload);
    return JSON.parse(line.value);
  }
  const first = await invoke(JSON.stringify({command:'sync_document', args:{base:null}}));
  if ('Err' in first) throw Error(JSON.stringify(first.Err));
  await seed(page, 1);
  await page.exposeFunction('editSessionInvoke', invoke);
  await page.addInitScript(initial => {
    const api = window.__TAURI_INTERNALS__, fallback = api.invoke;
    window.__layoutDocument.projects = initial.update.document.projects;
    window.__catalogFrame = () => ({
      session:initial.session, active_context:initial.active_context, catalog_stamps:initial.catalog_stamps,
    });
    api.invoke = async (command, args) => {
      if (command === 'plugin:event|listen' && args.event === 'solve-result') return args.handler;
      if (!['dispatch','sync_document','implicit_sources','universe_sources','effective_quality_limit','machine_review'].includes(command)) {
        return fallback(command, args);
      }
      window.__layoutCalls.push({command, args});
      const response = await window.editSessionInvoke(JSON.stringify({command, args}));
      if ('Err' in response) throw response.Err;
      return response.Ok;
    };
  }, first.Ok);
}

// Make a competing edit without counting it as a click in the current window.
// Publish the host's actual deltas, including coalesced changes, to that window.
async function peerEdit(page, ...messages) {
  return page.evaluate(async messages => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    const before = runtime.captureEdit(messages[0].action.project);
    let expected = before;
    for (const message of messages) {
      const reply = await window.editSessionInvoke(JSON.stringify({command:'dispatch', args:{expected, message}}));
      if (!reply.Ok?.changed) throw Error(JSON.stringify(reply));
      expected = {...expected, revision:reply.Ok.revision};
    }
    await runtime.refresh();
    return before;
  }, messages);
}

module.exports = {editSession, peerEdit};
