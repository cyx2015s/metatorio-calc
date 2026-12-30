// Document deltas, edits, implicit sources and history come from one Rust host.
// Plating sessions also read the installed catalog, previews and suggestions there.
const {spawn} = require('node:child_process');
const {createInterface} = require('node:readline');
const path = require('node:path');
const {seed} = require('./mechanic-layout.cjs');

async function editSession(page, projects, {platingRacks} = {}) {
  const plating = platingRacks !== undefined;
  if (plating && (!Number.isInteger(platingRacks) || platingRacks < 1 || platingRacks > 65535)) {
    throw new RangeError('platingRacks must be a positive u16');
  }
  const binary = process.env.METATORIO_EDIT_SESSION;
  const args = binary ? [] : [
    'run', '--quiet', '--locked', '-p', 'metatorio-shell', '--no-default-features',
    '--features', 'highs', '--example', 'edit_session',
  ];
  if (plating) {
    if (!binary) args.push('--');
    args.push(String(platingRacks));
  }
  const child = spawn(binary || 'cargo', args,
    {cwd: path.resolve(__dirname, '../..'), windowsHide:true, stdio:['pipe','pipe','inherit']});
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
  await page.addInitScript(({initial, plating}) => {
    const api = window.__TAURI_INTERNALS__, fallback = api.invoke;
    const commands = new Set(['dispatch','sync_document','implicit_sources','universe_sources','effective_quality_limit','machine_review']);
    if (plating) for (const command of [
      'game_capabilities','list_contexts','catalog_index','process_page','process_coverage',
      'process_lookup','process_values','process_preview','suggest','mechanic_preview_batch',
      'preview_template','preview_local_edit','mechanic_options','editor_facts','prototype_detail',
    ]) commands.add(command);
    window.__layoutDocument.projects = initial.update.document.projects;
    window.__catalogFrame = () => ({
      session:initial.session, active_context:initial.active_context, catalog_stamps:initial.catalog_stamps,
    });
    api.invoke = async (command, args = {}) => {
      if (command === 'plugin:event|listen' && args.event === 'solve-result') return args.handler;
      if (!commands.has(command)) return fallback(command, args);
      window.__layoutCalls.push({command, args});
      const response = await window.editSessionInvoke(JSON.stringify({command, args}));
      if ('Err' in response) throw response.Err;
      return response.Ok;
    };
  }, {initial:first.Ok, plating});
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
