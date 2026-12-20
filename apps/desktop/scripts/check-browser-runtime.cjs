const { readFileSync, readdirSync } = require('node:fs');
const path = require('node:path');

function assertBrowserRuntime(source, filename) {
  if (/\b(?:playwright(?:-core)?|external-browser-adapter)\b/.test(source)) {
    throw new Error(`Retired browser dependency in ${filename}`);
  }
}

function checkMain(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const filename = path.join(directory, entry.name);
    if (entry.isDirectory()) checkMain(filename);
    else if (/\.[cm]?js$/.test(entry.name) && !/\.(?:spec|test)\./.test(entry.name)) {
      assertBrowserRuntime(readFileSync(filename, 'utf8'), filename);
    }
  }
}

if (require.main === module) {
  const desktop = path.resolve(__dirname, '..');
  const manifest = require('../package.json');
  assertBrowserRuntime(JSON.stringify({ ...manifest.dependencies, ...manifest.optionalDependencies }), 'production dependencies');
  checkMain(path.join(desktop, 'electron'));
  console.log('Desktop production browser checks passed (0 Playwright or external-browser-adapter references).');
}

module.exports = { assertBrowserRuntime };
