import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as p from './projection.ts';
const f = JSON.parse(readFileSync(new URL('../fixtures/projection.json',import.meta.url),'utf8'));
test('shared projection wire fixture',()=>{
  assert.ok(p.isReadProjectionV1Request(f.request));
  assert.ok(p.isReadProjectionV1Response(f.response));
  assert.deepEqual(JSON.parse(JSON.stringify(f.response)),f.response);
  for(const [name,g] of Object.entries({
    DeliveryContract: p.isDeliveryContract,
    FailureStage: p.isFailureStage,
    CauseCode: p.isCauseCode,
    HelperLookupSource: p.isHelperLookupSource,
    HelperExitKind: p.isHelperExitKind,
    ProjectionOutcome: p.isProjectionOutcome,
    ProjectionStatus: p.isProjectionStatus,
    ProjectionValidity: p.isProjectionValidity,
    GateState: p.isGateState,
    ReviewState: p.isReviewState,
    FinalizationState: p.isProjectionFinalizationState,
    TimelineState: p.isTimelineState,
    AttemptState: p.isAttemptState,
    MatterPresentationPhase: p.isMatterPresentationPhase,
    MatterPresentationTone: p.isMatterPresentationTone,
    AttentionFlag: p.isAttentionFlag,
    PresentationActionKind: p.isPresentationActionKind,
  })){
    assert.ok(f.enums[name].every((v: unknown)=>g(v)));
    assert.ok(!g('invalid'));
  }
});
test('strict shapes, required nullable fields and diagnostic redaction',()=>{
  const v=f.response;
  for(const [g,value] of [[p.isReadProjectionV1Request,f.request],[p.isReadProjectionV1Response,v],[p.isMatterProjectionV2,v.items[0]],[p.isMatterPresentationV1,v.items[0].presentation],[p.isTurnAttemptProjection,v.attempts[0]],[p.isQuietRailProjection,v.rail[0]],[p.isNeedsYouActionProjection,v.actions[0]],[p.isFailureV1,v.attempts[0].failure]] as const){
    assert.ok(!g({...value,extra:1}));
  }
  assert.ok(!p.isReadProjectionV1Response({...v,nextCursor:null}));
  const failure=v.attempts[0].failure;
  for(const key of ['helperExists','helperExitKind','subject','causeCode']){
    const bad={...failure};delete bad[key];assert.ok(!p.isFailureV1(bad));
  }
  for(const key of ['providerRef','diagnosticId','userSafeMessage']){
    for(const value of ['sk-CANARY-SECRET-999','Bearer CANARY_TOKEN','/Users/secret/path/vault.json','ghp_123','https://secret']){
      assert.ok(!p.isFailureV1({...failure,[key]:value}));
    }
  }
});

test('optional values reject explicit null at every projection boundary', () => {
  const response = structuredClone(f.response);
  response.nextCursor = 'next';
  response.items[0].executionOutcome = null;
  response.items[0].verification.l2 = 'infra_unavailable';
  response.attempts[0].parentAttemptId = 'p';
  response.rail[0].attemptId = 'a';
  response.actions[0].blockedReason = 'blocked';
  assert.ok(p.isReadProjectionV1Response(response));
  for (const [key, field] of [
    ['items','runId'], ['attempts','parentAttemptId'], ['rail','attemptId'], ['actions','blockedReason']
  ] as const) {
    const bad = structuredClone(response);
    Object.assign(bad[key][0]!, {[field]: null});
    assert.ok(!p.isReadProjectionV1Response(bad));
  }
  assert.ok(!p.isReadProjectionV1Request({...f.request, afterSeq:null}));
  assert.ok(p.isReadProjectionV1Request({...f.request, afterSeq:0, cursor:'c'}));
  assert.ok(!p.isActionSubject({attemptId:'a',gateId:'b'}));
});

test('both locales match all frozen diagnostic messages', () => {
  const {userSafeMessage, ...fields} = f.response.attempts[0].failure;
  assert.ok(userSafeMessage);
  for (const causeCode of p.CAUSE_CODES) {
    for (const locale of ['zh', 'en'] as const) {
      const diagnostic = p.createFailureV1({...fields, causeCode}, locale);
      assert.equal(diagnostic.userSafeMessage, f.messages[causeCode][locale === 'zh' ? 0 : 1]);
      assert.ok(p.isFailureV1(JSON.parse(JSON.stringify(diagnostic))));
    }
  }
});

test('unknown turn carries only controlled interruption facts', () => {
  const row = {...f.response.attempts[0], state:'effect_unknown', retryable:false};
  row.failure = p.createFailureV1({...row.failure, failureStage:'codex_turn', causeCode:'STREAM_DISCONNECTED', retryable:false}, 'zh');
  assert.ok(p.isTurnAttemptProjection(row));
  assert.ok(!p.isTurnAttemptProjection({...row, failure:{...row.failure, stderr:'private'}}));
  assert.ok(!p.isTurnAttemptProjection({...row, failure:{...row.failure, userSafeMessage:'/secret'}}));
  delete row.failure;
  assert.ok(p.isTurnAttemptProjection(row));
});

test('live subjects match the shared four-target matrix after object decoding', () => {
  const cases = JSON.parse(readFileSync(new URL('../fixtures/action-subjects.json', import.meta.url), 'utf8'));
  const {subject: _, ...action} = f.response.actions[0];
  assert.equal(p.isNeedsYouActionProjection(action), false);
  for (const {raw, valid, duplicate} of cases) {
    assert.equal(p.parseActionSubject(raw) !== undefined, valid, raw);
    // Object-only guards see the already folded value.
    if (duplicate) continue;
    const subject = JSON.parse(raw);
    assert.equal(p.isActionSubject(subject), valid, raw);
    assert.equal(p.isReadProjectionV1Response({...f.response, actions: [{...action, subject}]}), valid, raw);
  }
});
