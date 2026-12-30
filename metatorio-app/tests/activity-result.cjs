const assert = require('node:assert/strict');

// A blank cell must not satisfy an assertion against a genuine zero.
function numericValue(value) {
  assert.ok(typeof value === 'number' || typeof value === 'string' && value.trim(), 'Missing numeric result');
  const number = Number(value);
  assert.ok(Number.isFinite(number), 'Invalid numeric result: ' + value);
  return number;
}

async function displayedCost(dialog, result, label = '最小成本') {
  const cost = numericValue(await result.getByRole('status', {name:label, exact:true}).innerText());
  const unit = (await result.locator('strong span').innerText()).trim();
  assert.ok(unit, 'Missing cost unit');
  // The result must use the same unit shown in the loaded model's summary.
  await dialog.getByText('成本单位 ' + unit, {exact:true}).waitFor();
  return cost;
}

module.exports = {displayedCost, numericValue};
