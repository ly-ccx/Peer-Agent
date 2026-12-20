import assert from 'node:assert/strict';
import { createServer } from 'node:http';

export const scenarios = {
  quiet: { input: 'Begin silent coordination', title: 'Audit the release evidence', question: 'Which recorded marker should I verify?' },
  choice: { input: 'Choose the release scope', title: 'Choose the release scope', question: 'Which rollout scope should we use?' },
  cancel: { input: 'Review the rollback rehearsal', title: 'Review rollback rehearsal', question: 'Should we keep this rehearsal open?' },
  text: { input: 'Confirm the release coverage', title: 'Confirm release coverage', question: 'What should this check cover?' },
};

const steerText = 'Inspect and preserve the recorded release marker.';
const quietQuestionCount = 5;

const context = 'The audit found two viable ways to publish the release. The choice affects who can access it.';
const options = [
  { id: 'pilot', label: 'Pilot group', summary: 'Limit the rollout to the internal pilot.', recommended: true },
  { id: 'everyone', label: 'All users', summary: 'Enable the rollout for every user.' },
];

function eventPayload(text, kind) {
  const match = text.match(new RegExp(`<${kind}>([^]*?)</${kind}>`));
  if (!match) return null;
  return JSON.parse(match[1].replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&'));
}

function writeAnswer(res, id, answer) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
  const send = (delta, finish_reason = null, usage) =>
    res.write(`data: ${JSON.stringify({ id, choices: [{ index: 0, delta, finish_reason }], usage })}\n\n`);
  if (typeof answer === 'string') {
    send({ role: 'assistant', content: answer });
    send({}, 'stop', { prompt_tokens: 20, completion_tokens: 8, total_tokens: 28 });
  } else {
    send({ role: 'assistant', tool_calls: [{
      index: 0, id, type: 'function', function: { name: answer.name, arguments: JSON.stringify(answer.args) },
    }] });
    send({}, 'tool_calls', { prompt_tokens: 20, completion_tokens: 8, total_tokens: 28 });
  }
  res.end('data: [DONE]\n\n');
}

export async function startCoordinationModelFixture() {
  const gates = new Map();
  const requests = [];
  const errors = [];
  const workers = new Map();
  let holdHandoffs = true;
  let observedSteer = false;
  let requestCount = 0;
  const tool = (name, args) => ({ name, args });
  const waitAt = gate => new Promise(resolve => gates.set(gate, resolve));
  const choices = Object.values(scenarios);

  function workerAnswer(key, scenario, full) {
    const step = workers.get(key) ?? { reads: 0, questions: 0, notices: 0 };
    workers.set(key, step);
    if (key !== 'quiet') {
      if (step.questions++) return 'The selected release scope has been recorded.';
      return tool('request_parent_input', {
        kind: 'decision', question: scenario.question, context,
        options: key === 'choice' ? options : [],
        artifactRefs: [{ kind: 'workspace_path', path: 'README.md' }],
      });
    }
    if (step.reads === step.questions && step.questions < quietQuestionCount) {
      step.reads++;
      return tool('read_file', { path: 'README.md' });
    }
    if (step.notices < 12) {
      step.notices++;
      return tool('notify_parent', {
        kind: step.notices === 1 ? 'advisory_blocker' : 'progress',
        needsParentAction: step.notices === 1,
        summary: `Checked case ${step.notices} against the release checklist.`,
        artifactRefs: [{ kind: 'workspace_path', path: 'README.md' }],
      });
    }
    if (step.questions < quietQuestionCount) {
      const question = step.questions === 0 ? scenario.question : `What should check ${step.questions + 1} compare with the marker?`;
      step.questions++;
      return tool('request_parent_input', { kind: 'clarification', question,
        artifactRefs: [{ kind: 'workspace_path', path: 'README.md' }] });
    }
    assert.match(full, /RC_FIXTURE_OK/);
    return 'Verified the release evidence with the recorded marker.';
  }

  async function respond(body, res) {
    const id = `adr143-${++requestCount}`;
    const messages = body.messages ?? [];
    const users = messages.filter(row => row.role === 'user');
    const texts = users.map(row => typeof row.content === 'string' ? row.content
      : Array.isArray(row.content) ? row.content.map(part => part.text ?? '').join('\n') : '');
    const lastUser = texts.at(-1) ?? '';
    const worker = Object.entries(scenarios).find(([, scenario]) =>
      texts.some(line => line.startsWith(`Delegated Task: ${scenario.title}`)));
    const lastTool = messages.at(-1)?.role === 'tool' ? String(messages.at(-1).content) : '';
    const offered = (body.tools ?? []).map(tool => tool.function?.name);
    const question = eventPayload(lastUser, 'worker_question');
    const receipt = eventPayload(lastUser, 'user_decision_receipt');
    const notice = eventPayload(lastUser, 'worker_notice');
    const steer = notice?.notice?.kind === 'advisory_blocker';
    const start = choices.find(scenario => lastUser === scenario.input);
    const kind = question ? 'question' : receipt ? 'receipt' : notice ? 'notice' : start ? 'start'
      : lastUser === 'Unrelated release note.' ? 'unrelated' : 'other';
    const request = { id, worker: worker?.[0], kind };
    requests.push(request);
    let answer = 'NO_REPLY';
    if (worker) {
      const [key, scenario] = worker;
      if (key === 'quiet' && !workers.has(key)) await waitAt('startQuiet');
      if (key === 'quiet' && workers.get(key)?.notices === 1) {
        const result = JSON.parse(lastTool);
        assert.equal((result.output ?? result).ended, false);
        await waitAt('continueAfterSteer');
      }
      if (key === 'quiet' && texts.some(line => line.includes(steerText))) observedSteer = true;
      answer = workerAnswer(key, scenario, JSON.stringify(messages));
    } else if (start && !lastTool) {
      answer = tool('spawn_session', {
        title: start.title, brief: `Review the release checklist for ${start.title}. Use parent coordination for any decision.`,
        kind: 'research', readOnly: true, requiredCapabilities: ['local.file.read'],
        successCriteria: [{ kind: 'file-contains', description: 'Confirm the fixture marker', path: 'README.md', expect: 'RC_FIXTURE_OK' }],
      });
    } else if ((question || receipt || steer) && messages.at(-1)?.role !== 'tool') {
      if (question?.question === scenarios.quiet.question) await waitAt('answerQuiet');
      if (receipt && holdHandoffs) await waitAt('handoff-' + receipt.sessionId);
      answer = tool('activate_skill_pack', { pack: 'session_ops' });
    } else if (question || receipt || steer) {
      const lastCall = messages.findLast(message => message.role === 'assistant' && message.tool_calls?.length)?.tool_calls?.[0];
      if (lastCall?.function?.name === 'activate_skill_pack') {
        if (receipt) {
          const value = receipt.receipt;
          const ids = { sessionId: receipt.sessionId, requestId: value.requestId,
            expectedRequestRevision: receipt.revision, receiptId: value.receiptId };
          answer = value.actionKind === 'cancel'
            ? tool('cancel_session', { ...ids, reason: 'User cancelled the rehearsal.' })
            : tool('message_session', { ...ids, intent: 'answer', text: 'Continue with the recorded user decision.' });
        } else if (steer) {
          answer = tool('message_session', { sessionId: notice.sessionId, intent: 'amend', text: steerText });
        } else if (choices.some(scenario => scenario !== scenarios.quiet && question.question === scenario.question)) {
          answer = tool('escalate_worker_question', {
            requestId: question.requestId, expectedRevision: question.revision, reason: 'product_ambiguity',
            parentRationale: 'The task brief leaves the rollout scope open. The pilot limits early exposure while we collect feedback.',
          });
        } else {
          answer = tool('message_session', {
            sessionId: question.sessionId, intent: 'answer', text: 'Confirm the RC_FIXTURE_OK marker in README.md.',
            requestId: question.requestId, expectedRequestRevision: question.revision,
          });
        }
      } else if (!lastTool.includes('"ok":true') && !lastTool.includes('"ok": true')) {
        errors.push(`Core rejected fixture ${lastCall?.function?.name}: ${lastTool.slice(0, 500)}`);
      }
    }
    if (typeof answer !== 'string') {
      assert.ok(offered.includes(answer.name), `Expected projected ${answer.name}. Offered ${offered.join(', ')}`);
      request.tool = answer.name;
    }
    request.finished = true;
    if (!res.destroyed) writeAnswer(res, id, answer);
  }

  const server = createServer(async (req, res) => {
    try {
      assert.equal(req.method, 'POST');
      assert.equal(req.url, '/v1/chat/completions');
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      await respond(JSON.parse(Buffer.concat(chunks).toString()), res);
    } catch (error) {
      errors.push(error.message);
      res.destroy();
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  function release(gate) {
    const resolve = gates.get(gate);
    gates.delete(gate);
    resolve?.();
  }
  return {
    url: `http://127.0.0.1:${server.address().port}/v1`,
    errors, requests, gates, quietQuestionCount,
    get observedSteer() { return observedSteer; },
    release,
    allowHandoffs() {
      holdHandoffs = false;
      for (const key of gates.keys()) if (key.startsWith('handoff-')) release(key);
    },
    close() {
      for (const key of gates.keys()) release(key);
      server.closeAllConnections();
      server.close();
    },
  };
}
