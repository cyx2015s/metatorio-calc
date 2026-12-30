// Document deltas, edits, implicit sources and history come from one Rust host.
// Plating sessions also read the installed catalog, previews and suggestions there.
const {lineSession} = require('./line-session.cjs');
const {seed} = require('./mechanic-layout.cjs');

async function editSession(page, projects, {platingRacks, projectFiles = [], solve = false} = {}) {
  const plating = platingRacks !== undefined;
  if (plating && (!Number.isInteger(platingRacks) || platingRacks < 1 || platingRacks > 65535)) {
    throw new RangeError('platingRacks must be a positive u16');
  }
  if (plating && projectFiles.length) throw Error('Choose a plating session or a project file session');
  const binary = require('./rust-hosts.cjs').editSession();
  const args = plating ? [String(platingRacks)] : projectFiles.length ? ['--files', ...projectFiles] : [];
  const {write, invoke} = lineSession(page, binary, args);
  write(JSON.stringify(projects));
  const first = await invoke(JSON.stringify({command:'sync_document', args:{base:null}}));
  if ('Err' in first) throw Error(JSON.stringify(first.Err));
  await seed(page, 1);
  await page.exposeFunction('editSessionInvoke', invoke);
  await page.addInitScript(({initial, plating, solve}) => {
    const api = window.__TAURI_INTERNALS__, fallback = api.invoke;
    const commands = new Set(['dispatch','sync_document','open_project_file','natural_sources','effective_quality_limit','machine_review']);
    if (solve) commands.add('solve_scope');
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
  }, {initial:first.Ok, plating, solve});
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

module.exports = {editSession, peerEdit};
