// Document deltas, edits, implicit sources and history come from one Rust host.
// Catalog sessions also read the installed prototypes, previews and suggestions there.
const {lineSession} = require('./line-session.cjs');
const {seed} = require('./mechanic-layout.cjs');

async function editSession(page, projects, {
  platingRacks, prototypes, contexts, extension, env, projectFiles = [], solve = false,
  catalog = platingRacks !== undefined || prototypes !== undefined,
} = {}) {
  const plating = platingRacks !== undefined;
  const custom = prototypes !== undefined;
  if (plating && (!Number.isInteger(platingRacks) || platingRacks < 1 || platingRacks > 65535)) {
    throw new RangeError('platingRacks must be a positive u16');
  }
  if ([plating, custom, projectFiles.length > 0].filter(Boolean).length > 1)
    throw Error('Choose one of plating, prototypes or project files');
  if ((contexts || extension) && !custom) throw Error('Additional contexts or an extension require an initial prototypes selection');
  const binary = require('./rust-hosts.cjs').editSession();
  const args = extension ? ['--extension', extension] : custom ? ['--prototypes'] : plating ? [String(platingRacks)] : projectFiles.length ? ['--files', ...projectFiles] : [];
  const {write, invoke} = lineSession(page, binary, args, {env, timeout:60_000});
  write(JSON.stringify(custom ? {projects, prototypes, contexts} : projects));
  const first = await invoke(JSON.stringify({command:'sync_document', args:{base:null}}));
  if ('Err' in first) throw Error(JSON.stringify(first.Err));
  await seed(page, 1);
  await page.exposeFunction('editSessionInvoke', invoke);
  await page.addInitScript(({initial, catalog, solve}) => {
    const api = window.__TAURI_INTERNALS__, fallback = api.invoke;
    const commands = new Set(['dispatch','sync_document','workspace_tabs','prepare_workspace_exit','plugin:resources|close','open_project_file','natural_sources','effective_quality_limit','machine_review']);
    for (const name of [
      'game_capabilities', 'game_document_menu', 'open_game_document', 'query_game_document',
      'edit_game_document', 'save_game_document', 'close_tab', 'persist_tab', 'cancel_analysis',
    ]) commands.add(name);
    if (solve) commands.add('solve_scope');
    if (catalog) for (const command of [
      'document_asset','list_contexts','catalog_index','process_page','process_coverage',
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
  }, {initial:first.Ok, catalog, solve});
  return async (command, args = {}) => {
    const reply = await invoke(JSON.stringify({command, args}));
    if ('Err' in reply) throw Error(String(reply.Err));
    return reply.Ok;
  };
}

// Make a competing edit without counting it as a click in the current window.
// Publish the host's actual deltas, including coalesced changes, to that window.
async function peerEdit(page, ...messages) {
  return page.evaluate(async messages => {
    const { runtime } = await import('/src/lib/runtime/store.svelte.ts');
    const before = runtime.captureEdit(messages[0].action.project);
    let revision = before.revision;
    for (const message of messages) {
      // Undo/redo use the workspace cursor of the preceding publication.
      const expected = message.scope === 'history' ? {session:before.session, revision} : {...before, revision};
      const reply = await window.editSessionInvoke(JSON.stringify({command:'dispatch', args:{expected, message}}));
      if (!reply.Ok?.changed) throw Error(JSON.stringify(reply));
      revision = reply.Ok.revision;
    }
    await runtime.refresh();
    return before;
  }, messages);
}

async function openExample(browser,url,name,prepare,provider) {
  const extension = require('node:path').resolve(__dirname, '../../example/extensions',name);
  const read = file => JSON.parse(require('node:fs').readFileSync(require('node:path').join(extension, file), 'utf8'));
  const {projects} = read('sample.metatorio');
  projects[0].settings.time_scale = 'seconds';
  const factory = projects[0].scopes[0];
  const prototypes=read('dump.json');
  prepare?.(projects[0],factory,prototypes);
  const page = await browser.newPage({viewport:{width:1600,height:1000}});
  await editSession(page,projects,{extension:provider??extension,prototypes,solve:true});
  await page.goto(url);
  await page.evaluate(async () => { window.editor = (await import('/src/lib/runtime/store.svelte.ts')).runtime; });
  const idle = () => page.waitForFunction(() => !window.editor.busy && !window.editor.isSolvingCurrent);
  const solve = async () => {
    await idle();
    return page.evaluate(async () => { await window.editor.recompute(); return window.editor.solve; });
  };
  return {page,factory,idle,solve};
}

module.exports = {editSession, peerEdit, openExample};
