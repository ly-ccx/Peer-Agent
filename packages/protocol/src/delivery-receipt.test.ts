import { equal } from 'node:assert/strict';
import test from 'node:test';
import { decodeAdmissionReceipt, isBoundSubmitRequest, type ReceiptQuery } from './delivery-receipt.ts';

const q = { workspaceId:'w', registrationId:'bot', targetId:'l', targetKind:'main_chat',
  method:'project.bot.submitInput', operationId:'o' } as const satisfies ReceiptQuery;
test('read-only receipts require exact identity, integral count and a lossless revision', () => {
  const raw = JSON.stringify({original:q,evidence:{stage:'recorded',attemptId:'a',
    current:{coverage:'complete',queued:0,stateRevision:'9007199254740993'}}});
  equal(decodeAdmissionReceipt(raw,q)?.evidence.stage,'recorded');
  equal(decodeAdmissionReceipt(raw,{...q,registrationId:'new'}),undefined);
  for (const count of ['null','1.0','4294967296','-1','0,"qu\\u0065ued":0']) {
    equal(decodeAdmissionReceipt(raw.replace('"queued":0','"queued":'+count),q),undefined);
  }
  for (const revision of ['0','01','9223372036854775808']) {
    equal(decodeAdmissionReceipt(raw.replace('9007199254740993',revision),q),undefined);
  }
});

test('bound input cannot lose its original matter or version', () => {
  const request = { workspaceId: 'w', inputId: 'op', matterId: 'm', expectedVersion: 9, text: 'a', surface: 'desktop' };
  equal(isBoundSubmitRequest(request), true);
  for (const expectedVersion of [undefined, null, 0, -1, 1.5, 2 ** 53]) {
    equal(isBoundSubmitRequest({ ...request, expectedVersion }), false);
  }
  equal(isBoundSubmitRequest({ ...request, matterId: '' }), false);
});
