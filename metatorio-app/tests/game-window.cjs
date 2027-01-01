// Exercise the installed Tauri JS close-request handler, including its
// automatic destroy() fallback. Only the native window side is simulated.
async function mockGameWindow(page, {pauseConnect = false, fixtures = []} = {}) {
  // UI-only plugins share one in-memory set of tabs. Real Rust sessions
  // below this wrapper supply their own ids, file state and history.
  if (fixtures === true || fixtures.length) await page.addInitScript(games => {
    const api = window.__TAURI_INTERNALS__;
    const invoke = api.invoke.bind(api);
    const tabs = new Map();
    let next = 0;
    api.invoke = async (cmd, args) => {
      const result = await invoke(cmd, args);
      if (cmd === 'workspace_tabs') return {...result, tabs:[...result.tabs, ...tabs.values()]};
      if (cmd === 'close_tab') tabs.delete(args.expected.id);
      if (cmd === 'open_game_document' && result && (games === true || games.includes(args.game))) {
        const id = 'sample-' + ++next;
        const tab = {id, game:args.game, title:args.game, file:null, unavailable:[], ...result};
        tabs.set(id, tab);
        return tab;
      }
      if (cmd === 'edit_game_document') {
        const base = [...tabs.values()].find(t => t.session === args.session);
        if (base) {
          const tab = {...base, ...result};
          tabs.set(tab.id, tab);
          return tab;
        }
      }
      return result;
    };
  }, fixtures);
  await page.addInitScript(pauseConnect => {
    const api = window.__TAURI_INTERNALS__;
    const invoke = api.invoke.bind(api);
    const callback = api.transformCallback?.bind(api);
    const callbacks = new Map(), listeners = new Map();
    const event = 'tauri://close-requested';
    const changes = new Map(), opening = new Map();
    api.metadata = { currentWindow: { label: 'main' } };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ ??= { unregisterListener() {} };
    window.gameWindow = {
      closed:false, destroyed:false,
      changed(payload) {
        for (const [id, handler] of changes) handler({event:'workspace-changed', id, payload});
      },
      open() {
        for (const [id, handler] of opening) handler({event:'documents-requested', id, payload:null});
      },
      async request() {
        if (listeners.size !== 1) throw Error('Expected a single close guard');
        for (const [id, handler] of [...listeners]) await handler({ event, id, payload:null });
      },
    };
    api.transformCallback = (handler, once) => {
      const id = callback ? callback(handler, once) : callbacks.size + 1;
      callbacks.set(id, handler);
      return id;
    };
    api.invoke = async (cmd, args) => {
      if (cmd === 'plugin:event|listen' && args.event === 'documents-requested') {
        opening.set(args.handler, callbacks.get(args.handler));
        return args.handler;
      }
      if (cmd === 'plugin:event|unlisten' && args.event === 'documents-requested') {
        opening.delete(args.eventId);
        return;
      }
      if (cmd === 'plugin:event|listen' && args.event === 'workspace-changed') {
        changes.set(args.handler, callbacks.get(args.handler));
        return args.handler;
      }
      if (cmd === 'plugin:event|unlisten' && args.event === 'workspace-changed') {
        changes.delete(args.eventId);
        return;
      }
      if (cmd === 'plugin:event|listen' && args.event === event) {
        if (args.target.kind !== 'Window' || args.target.label !== 'main') throw Error('Wrong close target');
        if (pauseConnect) {
          await new Promise(resolve => { window.gameWindow.connect = resolve; });
          pauseConnect = false;
        }
        listeners.set(args.handler, callbacks.get(args.handler));
        return args.handler;
      }
      if (cmd === 'plugin:event|unlisten' && args.event === event) {
        // Replaying close before the native listener is gone would recurse.
        await new Promise(resolve => setTimeout(resolve, 0));
        if (!listeners.delete(args.eventId)) throw Error('Unknown close listener');
        return;
      }
      if (cmd === 'plugin:window|close') {
        if (args.label !== 'main' || listeners.size) throw Error('Unsafe window close');
        if (window.gameWindow.failClose) {
          window.gameWindow.failClose = false;
          throw Error('Close rejected');
        }
        window.gameWindow.closed = true;
        return;
      }
      if (cmd === 'plugin:window|destroy') { window.gameWindow.destroyed = true; return; }
      return invoke(cmd, args);
    };
  }, pauseConnect);
}

module.exports = { mockGameWindow };
