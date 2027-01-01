import { expect, test } from 'bun:test';
import { reportError } from '../../integration-tests/acceptance/report.js';

test('only the failed assertion and operation reach the published report', () => {
  const sensitive = 'http://localhost:1234/token /home/profile secret-value';
  expect(reportError(new Error('expect(received).toEqual(expected)\n' + sensitive), 'sending'))
    .toBe('toEqual assertion failed while sending');
  expect(reportError(new Error(sensitive), 'sending')).toBe('Failure while sending');
  expect(reportError(new Error('Unexpected browser errors: ' + sensitive), 'checking the page'))
    .toBe('Unexpected browser errors while checking the page');
});
