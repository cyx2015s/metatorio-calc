// Cargo reuses the same debug path across different assemblies. Ask
// for the requested features, and only build the hosts this test uses.
const { execFileSync } = require('node:child_process');
const path = require('node:path');

function host(variable, pkg, {example, features} = {}) {
  let binary;
  return () => {
    if (binary) return binary;
    if (process.env[variable]) return path.resolve(process.env[variable]);
    const name = example ?? pkg;
    const output = execFileSync('cargo', [
      'build', '--locked', '--message-format=json-render-diagnostics', '-p', pkg,
      example ? '--example' : '--bin', name,
      ...(features ? ['--no-default-features', '--features', features] : []),
    ], {
      cwd: path.resolve(__dirname, '../..'), windowsHide:true, encoding:'utf8',
      maxBuffer:32*1024*1024, stdio:['ignore','pipe','inherit'],
    });
    for (const line of output.trim().split(/\r?\n/)) {
      const record = JSON.parse(line);
      if (record.reason === 'compiler-artifact' && record.target.name === name && record.executable) {
        binary = record.executable;
        return binary;
      }
    }
    throw Error('Cargo did not report an executable for ' + pkg + ' / ' + name);
  };
}

const product = 'product,highs';
const dsp = 'stdio,dsp-tools,dsp-logistics,highs';
module.exports = {
  product: host('METATORIO_HEADLESS', 'metatorio-headless', {features:product}),
  productSession: host('METATORIO_GAME_SESSION', 'metatorio-headless', {example:'game_session', features:product}),
  dsp: host('METATORIO_HEADLESS', 'metatorio-headless', {features:dsp}),
  dspSession: host('METATORIO_DSP_SESSION', 'metatorio-headless', {example:'game_session', features:dsp}),
  kiln: host('METATORIO_KILN', 'metatorio-game-mcp', {example:'kiln', features:'stdio'}),
  editSession: host('METATORIO_EDIT_SESSION', 'metatorio-factorio-host', {example:'edit_session', features:'highs'}),
  replay: host('METATORIO_DOCUMENT_REPLAY', 'metatorio-native', {example:'document_replay', features:'workspace,highs'}),
};
