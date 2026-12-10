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
