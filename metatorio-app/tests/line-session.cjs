// Pair writes with reads on one long-lived process, even when a UI submits
// another request before the previous reply arrives.
const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');
const path = require('node:path');

function lineSession(page, binary, args, {env = process.env, timeout} = {}) {
  const child = spawn(binary, args, {
    cwd:path.resolve(__dirname, '../..'), env, windowsHide:true, stdio:['pipe','pipe','inherit'],
  });
  page.once('close', () => child.stdin.end());
  let failure;
  child.on('error', error => { failure = error; });
  child.stdin.on('error', error => { failure = error; });
  const responses = createInterface({input:child.stdout, crlfDelay:Infinity})[Symbol.asyncIterator]();
  function write(payload) {
    if (failure) throw failure;
    child.stdin.write(payload + '\n');
  }
  async function read() {
    const timer = timeout && setTimeout(() => {
      failure = Error(binary + ' timed out waiting for a reply');
      child.kill();
    }, timeout);
    try {
      const line = await responses.next();
      if (line.done) throw failure || Error(binary + ' exited before replying');
      return JSON.parse(line.value);
    } finally {
      clearTimeout(timer);
    }
  }
  async function invoke(payload) {
    write(payload);
    return read();
  }
  return {write, read, invoke};
}

module.exports = {lineSession};
