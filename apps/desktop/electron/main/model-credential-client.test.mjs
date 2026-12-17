import { test } from 'node:test';
import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { tmpdir } from 'node:os';

test('one signed client survives deletion of its original module directory and rejects changed siblings',
  { skip: process.platform !== 'darwin' }, t => {
    const home = realpathSync.native(mkdtempSync(path.join(tmpdir(), 'peer-move-')));
    t.after(() => rmSync(home, { recursive: true, force: true }));
    const app = path.join(home, 'old/Peer Agent.app');
    const host = path.join(app, 'Contents/MacOS/Peer Agent');
    const bin = path.join(app, 'Contents/Resources/bin');
    const helper = path.join(bin, 'peer-credential-helper');
    mkdirSync(path.dirname(host), { recursive: true });
    mkdirSync(bin, { recursive: true, mode: 0o700 });
    mkdirSync(path.join(home, 'moved'));
    copyFileSync(process.execPath, host);
    chmodSync(host, 0o700);
    execFileSync('/usr/bin/cc', ['-x', 'c', '-', '-o', helper], { input: String.raw`
      #include <stdio.h>
      #include <string.h>
      const char version[] = "peer-helper-version:1.2.3!";
      int main(void) {
        char input[256] = {0};
        fread(input, 1, sizeof(input)-1, stdin);
        puts(strstr(input, "ping") ? "{\"version\":1,\"ok\":true,\"data\":{\"status\":\"ready\"}}"
                                   : "{\"version\":1,\"ok\":true,\"data\":{\"secret\":null}}");
      }` });
    execFileSync('/usr/bin/codesign', ['--force', '-s', '-', helper]);
    chmodSync(helper, 0o700);
    copyFileSync(helper, path.join(bin, 'peer-native'));
    for (const file of ['model-credential-client.mjs', 'signed-bundle.cjs', 'signed-helper-worker.cjs']) {
      copyFileSync(new URL(file, import.meta.url), path.join(app, 'Contents/Resources', file));
    }
    symlinkSync(path.resolve(import.meta.dirname, '../../node_modules'), path.join(home, 'node_modules'));
    // Only the Developer ID requirements are simulated. PID lookup and
    // live CDHash checks for both the host and the child use macOS itself.
    writeFileSync(path.join(app, 'Contents/Resources/check.mjs'), `
      import assert from 'node:assert/strict';
      import fs from 'node:fs';
      import child from 'node:child_process';
      const run = child.spawnSync;
      let invalid = false;
      child.spawnSync = (tool, args, options) => {
        if (args.includes('--verify') && args.includes('-R')) {
          if (args.at(-1).endsWith('/peer-credential-helper')) {
            assert.match(args.at(-2), /82672N97RP.*identifier "peer-credential-helper"/);
            if (invalid) return { status: 1 };
          }
          return run(tool, ['--verify', '--strict', args.at(-1)], options);
        }
        return run(tool, args, options);
      };
      const { createDesktopCredentialClient } = await import('./model-credential-client.mjs');
      const client = createDesktopCredentialClient({dataHome: process.cwd(), timeoutMs:5000});
      function available() {
        assert.equal(client.ping().status, 'ready');
        assert.equal(client.getSecret('model/round53/api-key'), null);
      }
      available();
      fs.renameSync('old/Peer Agent.app', 'moved/Renamed.app');
      fs.rmSync('old', {recursive:true});
      available();
      const file = 'moved/Renamed.app/Contents/Resources/bin/peer-credential-helper';
      const denied = () => assert.throws(() => client.ping(), {causeCode:'BINDING_INVALID'});
      invalid = true;
      denied();
      invalid = false;
      fs.chmodSync(file, 0o600);
      denied();
      fs.renameSync(file, file + '.old');
      fs.symlinkSync(file + '.old', file);
      denied();
      fs.unlinkSync(file);
      fs.writeFileSync(file, 'tampered', {mode:0o700});
      denied();
    `);
    writeFileSync(path.join(app, 'Contents/Info.plist'), '<plist version="1.0"><dict><key>CFBundleExecutable</key><string>Peer Agent</string><key>CFBundleShortVersionString</key><string>1.2.3</string><key>CFBundleIdentifier</key><string>test.peer</string></dict></plist>');
    execFileSync('/usr/bin/codesign', ['--force', '-s', '-', app]);
    execFileSync(host, [path.join(app, 'Contents/Resources/check.mjs')], { cwd: home, timeout: 30000 });
  });
