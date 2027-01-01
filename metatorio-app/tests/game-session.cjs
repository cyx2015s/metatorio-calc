// Keep one DocumentHost for all tabs on this page. The companion picker path
// belongs to the child process, never to an IPC request from the page.
const {lineSession} = require('./line-session.cjs');
const {mockGameWindow} = require('./game-window.cjs');

function gameSession(page, binary, args, options) {
  const {invoke} = lineSession(page, binary, args, options);
  return async (command, params = {}) => {
    const reply = await invoke(JSON.stringify([command, params]));
    if ('Err' in reply) throw new Error(reply.Err);
    return reply.Ok;
  };
}

async function installGameSession(page, invoke, {pauseConnect = false} = {}) {
  await page.exposeFunction('gameSessionInvoke', invoke);
  await page.addInitScript(() => {
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args = {}) {
        if (command === 'take_initial_game') return null;
        return window.gameSessionInvoke(command, args);
      },
    };
  });
  await mockGameWindow(page, {pauseConnect});
}

module.exports = {gameSession, installGameSession};
