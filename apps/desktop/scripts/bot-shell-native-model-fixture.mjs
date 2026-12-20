import assert from 'node:assert/strict';
import { createServer } from 'node:http';

export const STREAM_INPUT = 'RC_NATIVE_STREAM';
export const STOP_INPUT = 'RC_NATIVE_STOP';
export const LONG_INPUT = 'RC_STREAM_LONG';
export const RETRY_INPUT = 'RC_NATIVE_RETRY';
export const RETRY_PROVIDER_MESSAGE = 'RC controlled provider rejection';
export const WORK_INPUT = 'RC_NATIVE_WORK';
export const CLASSIC_IMAGE_INPUT = 'RC_NATIVE_CLASSIC_IMAGE';
export const PRIVATE_REASONING = 'PRIVATE_REASONING_MUST_NOT_RENDER';
export const FIRST_PARAGRAPH = '我先看看项目的整体情况，整理好后告诉你重点。';
export const SECOND_PARAGRAPH = '项目把界面和本地执行分开了，我再确认它们如何连接。';
export const STREAM_REPLY = '**项目概况**\n\n- 界面展示结果，本地负责执行能力。\n- 开始修改前，先核对项目规则。';

export async function startBotShellModelFixture() {
  const requests = [];
  const errors = [];
  const active = new Map();
  let classicImagePath;

  function answer(body, res) {
    const messages = body.messages;
    const text = messages.findLast(message => message.role === 'user')?.content;
    const scenario = typeof text === 'string' ? text
      : Array.isArray(text) ? text.filter(part => part.type === 'text').map(part => part.text).join('\n') : '';
    const record = { scenario, model: body.model, effort: body.reasoning_effort, finished: false, disconnected: false };
    const round = 1 + requests.filter(request => request.scenario === scenario).length;
    requests.push(record);
    res.once('close', () => {
      record.disconnected = !record.finished;
      if (active.get(scenario)?.record === record) active.delete(scenario);
    });

    if (scenario === RETRY_INPUT && round === 1) {
      record.finished = true;
      res.writeHead(400, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: { message: RETRY_PROVIDER_MESSAGE, code: 'invalid_request_error' } }));
      return;
    }

    res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
    function send(delta, finish_reason, usage) {
      res.write(`data: ${JSON.stringify({ id: 'rc-smoke', choices: [{ index: 0, delta, finish_reason }], usage })}\n\n`);
    }
    function finish(finishReason = 'stop') {
      record.finished = true;
      send({}, finishReason, { prompt_tokens: 20, completion_tokens: 8, total_tokens: 28 });
      res.end('data: [DONE]\n\n');
    }
    if (/^RC_DETAIL_QUESTION_\d+$/.test(scenario)) {
      const tools = [
        ['list_files', { path: '.' }],
        ['read_file', { path: 'README.md' }],
        ['search_files', { path: 'rc-missing-search-root', query: 'RC_FIXTURE_OK' }],
        ['post_reply', { text: '你希望统计哪类记录？', question: {
          options: ['这个应用里的历史聊天', '其它工具里的工作记录'],
        } }],
      ];
      if (round <= tools.length) {
        const [name, args] = tools[round - 1];
        assert.ok(body.tools.some(tool => tool.function?.name === name), `missing real Bot tool ${name}`);
        send({ role: 'assistant', tool_calls: [{
          index: 0, id: `${scenario}-${round}`, type: 'function',
          function: { name, arguments: JSON.stringify(args) },
        }] }, null);
        finish('tool_calls');
        return;
      }
    }
    if (scenario === CLASSIC_IMAGE_INPUT && messages.at(-1)?.role !== 'tool') {
      assert.ok(classicImagePath, 'Classic permission probe path must belong to the isolated fixture');
      // ADR 165 Wave 3B retired JS reverse-callback `view_image`; exercise the
      // native Rust `write_file` (`local.file.write`) permission + Evidence path.
      assert.ok(body.tools.some(tool => tool.function?.name === 'write_file'), 'the real Classic runtime must project write_file');
      send({ role: 'assistant', tool_calls: [{
        index: 0, id: 'rc-classic-image', type: 'function',
        function: { name: 'write_file', arguments: JSON.stringify({ path: classicImagePath, content: 'RC_CLASSIC_PERMISSION_OK\n' }) },
      }] }, null);
      finish('tool_calls');
      return;
    }
    if (scenario === STREAM_INPUT || scenario === LONG_INPUT || (scenario === STOP_INPUT && round === 1)) {
      send({ role: 'assistant', reasoning_content: PRIVATE_REASONING }, null);
      active.set(scenario, { record, text: content => send({ content }, null), finish });
      return;
    }
    if (scenario === WORK_INPUT) {
      const last = messages.at(-1);
      const previousCall = messages.findLast(message => message.tool_calls?.length)?.tool_calls[0].function.name;
      let name, args;
      if (last.role !== 'tool') {
        name = 'activate_skill_pack';
        args = { packs: ['legacy_matter'] };
      } else if (previousCall === 'activate_skill_pack') {
        name = 'create_matter';
        args = { brief: { title: '核对项目说明', goal: '读取 README.md 并核对标记。', doneMeans: '说明文件包含 RC_FIXTURE_OK。' } };
      } else if (previousCall === 'create_matter') {
        const result = JSON.parse(last.content);
        const receipt = result.output ?? result;
        assert.ok(receipt.matterId && Number.isInteger(receipt.revision), last.content);
        name = 'dispatch_matter_run';
        args = { matterId: receipt.matterId, revision: receipt.revision, run: {
          executionMode: 'read_only_review', instruction: '请读取 README.md 并汇报标记。', requiredCapabilities: ['local.file.read'],
        } };
      }
      if (name) {
        assert.ok(body.tools.some(tool => tool.function?.name === name), name);
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'rc-native-' + name, type: 'function',
          function: { name, arguments: JSON.stringify(args) } }] }, null);
        finish('tool_calls');
        return;
      }
    }
    if (scenario.startsWith('Delegated Task: 核对项目说明')) {
      if (messages.at(-1)?.role === 'tool') {
        const observation = JSON.parse(messages.at(-1).content);
        assert.match(JSON.stringify(observation), /RC_FIXTURE_OK/);
        send({ content: '已读取项目说明并核对 RC_FIXTURE_OK。' }, null);
        finish();
      } else {
        send({ role: 'assistant', tool_calls: [{
          index: 0, id: 'rc-native-read', type: 'function',
          function: { name: 'read_file', arguments: JSON.stringify({ path: 'README.md' }) },
        }] }, null);
        finish('tool_calls');
      }
      return;
    }

    const reply = scenario === WORK_INPUT
      ? '正在核对项目说明。'
      : scenario.startsWith('[Host Wake Event Payload') || scenario.startsWith('[Autonomous Progression Wake]')
        ? (scenario.includes('已读取项目说明并核对 RC_FIXTURE_OK。') ? '项目说明已核对，找到 RC_FIXTURE_OK。' : 'NO_REPLY')
        : scenario ? 'RC scripted reply: ' + scenario : 'NO_REPLY';
    send({ role: 'assistant', content: reply }, null);
    finish();
  }

  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') {
      errors.push(`Unexpected fixture request: ${req.method} ${req.url}`);
      res.writeHead(404).end();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      answer(JSON.parse(Buffer.concat(chunks).toString('utf8')), res);
    } catch (error) {
      errors.push(error.message);
      res.destroy();
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  server.unref();
  return {
    url: `http://127.0.0.1:${server.address().port}/v1`,
    requests,
    errors,
    setClassicImagePath: file => { classicImagePath = file; },
    streaming: scenario => active.has(scenario),
    send(scenario, content) {
      assert.ok(active.has(scenario), `No active request for ${scenario}`);
      active.get(scenario).text(content);
    },
    finish(scenario) {
      assert.ok(active.has(scenario), `No active request for ${scenario}`);
      active.get(scenario).finish();
    },
    close() {
      server.closeAllConnections();
      server.close();
    },
  };
}
