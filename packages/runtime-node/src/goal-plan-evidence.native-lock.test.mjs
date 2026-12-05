import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { createGoalPlanStore } from './goal-plan-store.mjs';

test('Plan-owned provenance ignores the fenced legacy ledger and its writer lock', t => {
 const root=mkdtempSync(join(tmpdir(),'peer-evidence-lock-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
 const s=createGoalPlanStore({storeDir:root});
 const plan=s.createPlan({conversationId:'owned',title:'Plan',goal:'Owned'});
 const file=join(root,'evidence-index.jsonl');
 const before=Buffer.from('{"evidenceRef":"evidence://legacy"}\n');
 writeFileSync(file,before);
 mkdirSync(file+'.lock');
 s.recordEvidenceRefs({evidenceRefs:['evidence://first'],toolCallId:'first',planId:plan.planId,conversationId:'owned',createdAt:'2026-11-14T00:00:00.000Z'});
 assert.deepEqual(readFileSync(file),before);
 assert.equal(s.findEvidenceIndexRecords(['evidence://first','evidence://legacy'],plan).length,1);
 assert.equal(s.findEvidenceIndexRecords(['evidence://first','evidence://legacy']).length,0);
});
