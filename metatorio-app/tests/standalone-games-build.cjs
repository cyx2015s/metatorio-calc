// A fresh embedder must be able to reproduce the desktop assets without
// SvelteKit, a workspace checkout, its generated bindings or product plugins.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const entry = 'vite.games.config.js';
const sources = [
  entry, 'src/games/index.html', 'src/games/main.ts', 'src/lib/app.css',
  'src/lib/runtime/desktop-commands.ts', 'src/lib/runtime/documents.svelte.ts',
  'src/lib/runtime/game-bindings.ts', 'src/lib/runtime/theme-fonts.ts',
  'src/lib/ui/DocumentWindow.svelte', 'src/lib/ui/download.ts', 'src/lib/ui/input.ts',
  'src/lib/ui/modal-backdrop.ts', 'src/lib/ui/analysis/GameTools.svelte',
  'src/lib/ui/analysis/GameArguments.svelte', 'src/lib/ui/analysis/GameReport.svelte',
];
const packages = ['vite', 'svelte', '@sveltejs/vite-plugin-svelte', 'typescript', '@tauri-apps/api'];

function compare(dir) {
  const expected = path.join(root, dir);
  const actual = path.join(sandbox, dir);
  assert.deepEqual(fs.readdirSync(actual).sort(), fs.readdirSync(expected).sort(), dir);
  for (const file of fs.readdirSync(expected, {withFileTypes:true})) {
    const name = path.join(dir, file.name);
    if (file.isDirectory()) compare(name);
    else assert.ok(fs.readFileSync(path.join(sandbox, name)).equals(fs.readFileSync(path.join(root, name))), name);
  }
}

const temporary = fs.realpathSync(os.tmpdir());
const sandbox = fs.mkdtempSync(path.join(temporary, 'metatorio-ui-'));
const links = [];
try {
  for (const name of sources) {
    const target = path.join(sandbox, name);
    fs.mkdirSync(path.dirname(target), {recursive:true});
    fs.copyFileSync(path.join(root, name), target);
  }
  // Reuse only these package trees at their installed versions, offline.
  const dependencies = {};
  for (const name of packages) {
    const source = fs.realpathSync(path.join(root, 'node_modules', name));
    const target = path.join(sandbox, 'node_modules', name);
    fs.mkdirSync(path.dirname(target), {recursive:true});
    fs.symlinkSync(source, target, 'junction');
    links.push(target);
    dependencies[name] = require(path.join(source, 'package.json')).version;
  }
  fs.writeFileSync(path.join(sandbox, 'package.json'), JSON.stringify({private:true, type:'module', dependencies}));
  execFileSync(process.execPath, ['node_modules/vite/bin/vite.js', 'build', '--config', entry], {
    cwd:sandbox, stdio:'inherit', windowsHide:true,
  });
  compare('game-build');
  console.log('Minimal document frontend reproduced every packaged asset byte for byte.');
} finally {
  for (const link of links) fs.unlinkSync(link);
  assert.equal(path.dirname(fs.realpathSync(sandbox)), temporary);
  fs.rmSync(sandbox, {recursive:true, maxRetries:3});
}
