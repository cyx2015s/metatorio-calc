// Exercise the shipped, standalone JS/CSS with no workspace command. The
// opt-in DSP smoke uses the same CLI, window and assertions as the full app.
const { withBrowser } = require('./browser-harness.cjs');
const { verifyDocumentTools } = require('./game-capabilities-browser.cjs');
const { verifyStarter } = require('./dsp-starter-browser.cjs');

withBrowser({
  port: Number(process.env.UI_TEST_PORT || 5497),
  preview: true,
  config: 'vite.games.config.js',
}, async (browser, url) => {
  await verifyDocumentTools(browser, url, {standalone:true});
  console.log('Standalone document discovery, editing, reports and export passed.');
  if (process.argv.includes('--dsp')) {
    await verifyStarter(browser, url, {standalone:true});
    console.log('Installed DSP starter, solve, adoption, history and saved copy passed.');
  }
}).catch(error => {console.error(error);process.exitCode = 1;});
