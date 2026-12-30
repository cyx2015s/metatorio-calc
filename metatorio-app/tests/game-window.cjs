// Exercise the installed Tauri JS close-request handler, including its
// automatic destroy() fallback. Only the native window side is simulated.
async function mockGameWindow(page) {
  await page.addInitScript(() => {
    const api = window.__TAURI_INTERNALS__;
    const invoke = api.invoke.bind(api);
    const callback = api.transformCallback?.bind(api);
    const callbacks = new Map(), listeners = new Map();
    const event = 'tauri://close-requested';
    const events = [];
    api.metadata = { currentWindow: { label: 'main' } };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ ??= { unregisterListener() {} };
    window.gameWindow = {
      events,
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
      if (cmd === 'plugin:event|listen' && args.event === event) {
        if (args.target.kind !== 'Window' || args.target.label !== 'main') throw Error('Wrong close target');
        events.push('listen');
        if (window.gameWindow.pauseListen) await window.gameWindow.pauseListen;
        listeners.set(args.handler, callbacks.get(args.handler));
        return args.handler;
      }
      if (cmd === 'plugin:event|unlisten' && args.event === event) {
        // Replaying close before the native listener is gone would recurse.
        await new Promise(resolve => setTimeout(resolve, 0));
        if (!listeners.delete(args.eventId)) throw Error('Unknown close listener');
        events.push('unlisten');
        return;
      }
      if (cmd === 'plugin:window|close') {
        if (args.label !== 'main' || listeners.size) throw Error('Unsafe window close');
        events.push('close');
        if (window.gameWindow.failClose) {
          window.gameWindow.failClose = false;
          throw Error('Close rejected');
        }
        return;
      }
      if (cmd === 'plugin:window|destroy') { events.push('destroy'); return; }
      return invoke(cmd, args);
    };
  });
}

module.exports = { mockGameWindow };
