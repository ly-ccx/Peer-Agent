import test from 'node:test';
import assert from 'node:assert/strict';
import type { MatterProjectionV2, QuietRailProjection } from '@peer-agent/protocol';
import { groupQuietTimeline } from './quietFeedGrouping.ts';

test('only the acked result/message pair folds, ties retain wire order, other sources stay visible', () => {
  const event = (eventId: string, sortKey: number, resultId?: string, foldedIntoMessageId?: string) =>
    ({eventId,sortKey,resultId,foldedIntoMessageId} as QuietRailProjection);
  const rail = [event('mail',1),event('wait',5),event('same',5,'r','m'),event('other',4,'else','m'),
    event('wrong',2,'r','other'),event('silent',1),event('no-link',1,'r')];
  for (const status of ['pending','dead_letter','acked']) {
    const items = [{resultId:'r', timeline:{status,messageId:'m'}} as MatterProjectionV2];
    const {ordered, folded} = groupQuietTimeline({items,rail});
    assert.deepEqual(ordered.map(e => e.eventId),['wait','same','other','wrong','mail','silent','no-link']);
    assert.deepEqual([...folded].map(e => e.eventId), status === 'acked' ? ['same'] : []);
    assert.equal(rail[0]?.eventId,'mail');
  }
});
