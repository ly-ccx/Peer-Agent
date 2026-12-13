import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { setTimeout as wait } from 'node:timers/promises';
import { homedir } from 'node:os';

export async function isolated(run) {
  const root = mkdtempSync('/tmp/peer-nsh-');
  const data = root + '/data';
  for (const dir of [data, root + '/tmp', root + '/studio', root + '/garden'])
    mkdirSync(dir);
  writeFileSync(root + '/studio/README.md', 'Peer • Studio\n');
  writeFileSync(data + '/settings.json', '{"language":"zh-CN"}');
  const png =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=';
  writeFileSync(root + '/studio/sample.png', Buffer.from(png, 'base64'));
  let posts = 0;
  const requests = [];
  let imageOnWire = false;
  const server = createServer(async (req, res) => {
    if (req.method === 'POST') posts++;
    let raw = '';
    req.setEncoding('utf8');
    for await (const part of req) raw += part;
    if (
      req.url !== '/v1/chat/completions' ||
      req.headers.authorization !== 'Bearer fixture-only'
    ) {
      res.writeHead(404).end();
      return;
    }
    const body = JSON.parse(raw);
    if (raw.includes('data:image/png')) imageOnWire = true;
    if (imageOnWire) console.log(JSON.stringify({ imageOnWire: true }));
    const user = body.messages.findLast((m) => m.role === 'user');
    const answered = body.messages
      .slice(body.messages.lastIndexOf(user) + 1)
      .some((m) => m.role === 'tool');
    const review = JSON.stringify(user).includes('检查文件');
    const wake = JSON.stringify(user).includes('output exactly NO_REPLY');
    requests.push({ review, answered, wake });
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    const send = (delta, finish_reason = null) =>
      res.write(
        'data: ' +
          JSON.stringify({
            id: 'local',
            choices: [{ index: 0, delta, finish_reason }],
          }) +
          '\n\n',
      );
    if (wake) {
      send({ role: 'assistant', content: 'NO_REPLY' });
      send({}, 'stop');
    } else if (JSON.stringify(user).includes('历史验收')) {
      send({
        role: 'assistant',
        content: '已核对本轮工作区索引。下一步检查分支状态与未提交文件。',
      });
      send({}, 'stop');
    } else if (review && !answered) {
      const tool = body.tools.find((t) => /^write_file$/.test(t.function.name));
      if (!tool) console.error(body.tools.map((t) => t.function.name));
      send({
        role: 'assistant',
        tool_calls: [
          {
            index: 0,
            id: 'review',
            type: 'function',
            function: {
              name: tool?.function.name ?? 'write_file',
              arguments: JSON.stringify({
                path: 'check.md',
                content: 'Local review',
              }),
            },
          },
        ],
      });
      send({}, 'tool_calls');
    } else {
      const reply = review
        ? '本次权限请求已处理。'
        : [
            '我建议先验证消息链路，再处理窗口细节。两个阶段都可以在本机独立验收。',
            '### 验收清单',
            '| 模块 | 检查项 | 预期结果 |\n| --- | --- | --- |\n| 对话 | 流式回复 | 逐段更新 |\n| 工作现场 | 切换事项 | 保留上下文 |',
            '本地示例使用 [Native Shell](https://nsh.dev) 的 Rust 接口。',
            '```rust\nlet theme = signal(Theme::Paper);\ntheme.set(Theme::Obsidian);\n```',
          ].join('\n\n');
      for (const content of reply.match(/[\s\S]{1,7}/gu)) {
        send({ role: 'assistant', content });
        await wait(48);
      }
      send({}, 'stop');
    }
    res.end('data: [DONE]\n\n');
  });
  const blocked = [
    '.peer',
    '.peer-agent',
    'Library/Application Support/Peer Agent',
    'Library/Application Support/@peer-agent/desktop',
    '.codex',
    '.claude',
    '.ssh',
    'Library/Keychains',
    '.gemini/antigravity-cli/settings.json',
    '.gemini/antigravity-cli/cache',
  ]
    .map(
      (p) =>
        '(subpath ' +
        JSON.stringify((process.env.NSH_DENY_HOME || homedir()) + '/' + p) +
        ')',
    )
    .join(' ');
  const policy =
    '(version 1)(allow default)(deny file-read* file-write* ' +
    blocked +
    ')' +
    '(deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.SecurityServer"))' +
    '(deny network-outbound (remote ip "*:*"))(allow network-outbound (remote ip "localhost:*"))';
  try {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const env = {
      HOME: root,
      CFFIXED_USER_HOME: root,
      TMPDIR: root + '/tmp',
      PEER_AGENT_HOME: data,
      PEER_DATA_HOME: data,
      PATH: '/usr/bin:/bin:/usr/sbin:/sbin',
      LANG: 'en_US.UTF-8',
      PEER_CORE_DAEMON: '0',
      NSH_SAMPLE_PNG: png,
      PEER_MODEL_ID: 'local-demo',
      PEER_MODEL_API_KEY: 'fixture-only',
      PEER_MODEL_BASE_URL: 'http://127.0.0.1:' + server.address().port + '/v1',
      PEER_ELECTRON_SHOW_WINDOW: '0',
      PEER_ELECTRON_TEST_WINDOW: 'hidden',
    };
    const launch = (binary, args = [], extra = {}) =>
      spawn('/usr/bin/sandbox-exec', ['-p', policy, binary, ...args], {
        cwd: root,
        env: { ...env, ...extra },
        stdio: [
          'pipe',
          'pipe',
          args.some((a) => a.startsWith('--inspect')) || extra.PEER_NATIVE
            ? 'pipe'
            : 'inherit',
        ],
      });
    return await run({
      root,
      data,
      launch,
      posts: () => posts,
      requests,
      receivedImage: () => imageOnWire,
    });
  } finally {
    server.closeAllConnections();
    server.close();
    rmSync(root, { recursive: true, force: true });
  }
}
