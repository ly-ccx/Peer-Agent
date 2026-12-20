import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { isAdvancedFieldError, parseCustomHeaders } from './modelConnectionDraft.ts';

describe('model connection draft header text', () => {
  it('empty text means no headers', () => {
    assert.equal(parseCustomHeaders(''), undefined);
    assert.equal(parseCustomHeaders('  \n\n   '), undefined);
  });

  it('parses one Name: value pair per line', () => {
    assert.deepEqual(
      parseCustomHeaders('X-Request-Source: peer-agent\n\n  X-Gateway-Project :  team-a  '),
      { 'X-Request-Source': 'peer-agent', 'X-Gateway-Project': 'team-a' },
    );
  });

  it('rejects lines that are not Name: value', () => {
    assert.throws(() => parseCustomHeaders('X-Tenant'), /custom_header_invalid_line/);
    assert.throws(() => parseCustomHeaders('X-Tenant:   '), /custom_header_invalid_line/);
    assert.throws(() => parseCustomHeaders(': value'), /custom_header_invalid_line/);
  });

  it('rejects auth and protocol headers regardless of case', () => {
    assert.throws(() => parseCustomHeaders('Authorization: Bearer x'), /custom_header_protected:authorization/);
    assert.throws(() => parseCustomHeaders('X-API-Key: k'), /custom_header_protected:x-api-key/);
    assert.throws(() => parseCustomHeaders('content-type: application/json'), /custom_header_protected:content-type/);
  });

  it('names the errors that point into the collapsed advanced settings', () => {
    assert.equal(isAdvancedFieldError('base_url_required'), true);
    assert.equal(isAdvancedFieldError('custom_header_invalid_line'), true);
    assert.equal(isAdvancedFieldError('custom_header_protected:authorization'), true);
    assert.equal(isAdvancedFieldError('api_key_required'), false);
    assert.equal(isAdvancedFieldError(undefined), false);
  });
});
