import assert from 'node:assert/strict';
import test from 'node:test';
import fc from 'fast-check';
import { propertyOptions } from '../../../../scripts/test-support/property-options.ts';
import { detectAtQuery, insertSessionMention } from '../../chat/state/sessionReference.ts';
import { boundedPresentation } from './presentationBudget.ts';

const token = fc.constantFrom('a', '猫', '𠀀', '🙂', '\u0301', '\u200d', '🌲');
const text = fc.array(fc.oneof(token, fc.constant('\n')), { maxLength: 64 }).map(parts => parts.join(''));

test('property_scalar_preview', () => {
  fc.assert(fc.property(text, fc.nat(75), fc.integer({ min: 1, max: 6 }), (source, characters, lines) => {
    let expected = '';
    let lineCount = 1;
    for (const point of source) {
      if (expected.length + point.length > characters || (point === '\n' && lineCount === lines)) break;
      expected += point;
      if (point === '\n') lineCount++;
    }
    const shown = boundedPresentation(source, { characters, lines });
    assert.equal(shown.text, expected);
    assert.equal(shown.shownCharacters, expected.length);
    assert.equal(shown.shownLines, expected ? lineCount : 0);
    assert.equal(shown.truncated, expected !== source);
  }), propertyOptions);
});

test('property_mention_offsets', () => {
  fc.assert(fc.property(text, fc.array(token, { maxLength: 12 }), text, (left, points, suffix) => {
    const prefix = left + ' ';
    const query = points.join('');
    const source = prefix + '@' + query + suffix;
    const match = detectAtQuery(source, prefix.length + 1 + query.length);
    assert.deepEqual(match, { start: prefix.length, query });
    const separator = /^\s/.test(suffix) ? '' : ' ';
    assert.equal(insertSessionMention(source, match.start, query, '项目'), prefix + '@项目' + separator + suffix);
  }), propertyOptions);
});
