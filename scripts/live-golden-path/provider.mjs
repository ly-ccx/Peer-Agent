import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';

export const peerBinding = { kind: 'peer', instanceId: 'peer-builtin', model: 'gate-peer-model', effort: 'high' };

export async function startProvider() {
  const observations = [];
  const server = createServer(async (request, response) => {
    try {
      assert.equal(request.url, '/v1/chat/completions');
      assert.equal(request.headers.authorization, 'Bearer synthetic-gate-provider-key');
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString());
      assert.equal(body.model, peerBinding.model);
      assert.equal(body.stream, true);
      const user = body.messages.findLast(message => message.role === 'user');
      const text = typeof user?.content === 'string' ? user.content : JSON.stringify(user?.content ?? '');
      const command = [...text.matchAll(/\[gate:([\w-]+)\]/g)].at(-1)?.[1];
      const toolReply = body.messages.slice(body.messages.lastIndexOf(user) + 1)
        .findLast(message => message.role === 'tool');
      const sentTool = Boolean(toolReply);
      observations.push({ command, sentTool, effort: body.reasoning_effort });
      if (command === 'peer-unauthorized') {
        response.writeHead(401, { 'Content-Type': 'application/json' });
        response.end(JSON.stringify({ error: { message: 'RAW_AUTH_ERROR Authorization: synthetic-gate-provider-key' } }));
        return;
      }
      if (command === 'fail-once') {
        response.writeHead(400, { 'Content-Type': 'application/json' });
        response.end(JSON.stringify({ error: { message: 'Controlled invalid model request', code: 'invalid_request_error' } }));
        return;
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      const chunk = (delta, finish, usage) => {
        response.write('data: ' + JSON.stringify({
          id: 'gate-completion', choices: [{ index: 0, delta, finish_reason: finish }], usage,
        }) + '\n\n');
      };
      if (command === 'stop') {
        chunk({role:'assistant', content:'Gate stream is active'}, null);
        return;
      }
      if (command === 'peer-tool' && !sentTool) {
        const tool = body.tools.find(tool => /^(?:read_file|read_files|read)$/.test(tool.function.name));
        assert.ok(tool, 'Peer file reader missing from the real runtime projection');
        const fields = tool.function.parameters.properties;
        const args = fields.path ? { path: 'src/app.txt' } : { paths: ['src/app.txt'] };
        chunk({ role: 'assistant', tool_calls: [
          { index: 0, id: 'gate-read', type: 'function', function: { name: tool.function.name, arguments: JSON.stringify(args) } },
        ] }, null);
        chunk({}, 'tool_calls', { prompt_tokens: 20, completion_tokens: 10, total_tokens: 30 });
      } else {
        const reply = command === 'peer-tool'
          ? toolReply.content
          : command === 'canary' ? text.match(/PEER-(?:CANARY|LIVE)-9421/)?.[0]
            : command ? 'peer:' + command : 'peer:ready';
        assert.ok(reply);
        chunk({ role: 'assistant', content: reply }, null);
        chunk({}, 'stop', { prompt_tokens: 16, completion_tokens: 8, total_tokens: 24 });
      }
      response.end('data: [DONE]\n\n');
    } catch {
      response.destroy();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    url: `http://127.0.0.1:${server.address().port}/v1`,
    observations,
    close: () => new Promise((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
      server.closeAllConnections();
    }),
  };
}

// This fixture supplies model decisions only. The real agy client sends each MCP
// request through ACP, HTTP, and the Core broker and consumes the result itself.
export async function startAgyProvider() {
  const model = 'gemini-2.5-pro';
  const server = createServer(async (request, response) => {
    try {
      if (request.method === 'GET' && request.url === '/v1/models') {
        response.writeHead(200, { 'Content-Type': 'application/json' });
        response.end(JSON.stringify({ data: [{ id: model, object: 'model', created: 1, owned_by: 'fixture' }] }));
        return;
      }
      assert.equal(request.url, '/v1/chat/completions');
      assert.equal(request.headers.authorization, 'Bearer peer-gate-fixture');
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const { messages, tools } = JSON.parse(Buffer.concat(chunks).toString());
      const dialogue = messages.slice(messages.findLastIndex(message => message.role === 'user'));
      const prompt = JSON.stringify(dialogue[0]?.content ?? '').replaceAll('\\"', '"');
      const results = dialogue.filter(message => message.role === 'tool');
      const mcp = tools?.find(tool => tool.function.name.toLowerCase() === 'call_mcp_tool');
      let delta = { role: 'assistant', content: 'Gate' };
      let finish = 'stop';
      if (mcp) {
        const id = prompt.match(/"matter_id":"(#[0-9]+)"/)?.[1];
        const path = prompt.match(/"path":"(src\/live-[0-9a-f-]+\.txt)"/)?.[1];
        assert.ok(id && path, 'Fixture did not receive the live MCP request');
        const calls = [
          ['matter_list', {}],
          ['matter_read', { matter_id: id, include_report: true }],
          ['workspace_read', { path }],
        ];
        if (results.length < calls.length) {
          const [ToolName, Arguments] = calls[results.length];
          delta = { role: 'assistant', tool_calls: [{
            index: 0, id: 'gate-mcp-' + results.length, type: 'function',
            function: { name: mcp.function.name, arguments: JSON.stringify({ ServerName: 'peer_control', ToolName, Arguments }) },
          }] };
          finish = 'tool_calls';
        } else {
          const markers = JSON.stringify(results).match(/GATE_(?:REPORT|FILE)_[0-9a-f-]+/g) ?? [];
          delta.content = [...new Set(markers)].join(' ') || 'Missing MCP results';
        }
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      for (const [chunk, reason] of [[delta, null], [{}, finish]]) {
        response.write('data: ' + JSON.stringify({
          id: 'gate-agy', object: 'chat.completion.chunk', created: 1, model,
          choices: [{ index: 0, delta: chunk, finish_reason: reason }],
        }) + '\n\n');
      }
      response.end('data: [DONE]\n\n');
    } catch {
      response.destroy();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    model, url: `http://127.0.0.1:${server.address().port}/v1`,
    close: () => new Promise((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
      server.closeAllConnections();
    }),
  };
}
