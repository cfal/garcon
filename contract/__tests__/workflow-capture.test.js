import { expect, test } from 'bun:test';
import { isWorkflowEntryPath, isWorkflowRelativePath } from '../workflow-capture.js';
import { WORKFLOW_MAX_BUNDLE_PATH_BYTES } from '../workflow-types.js';

test.each(['main.py', 'lib/helper.py', '..hidden/x.py', 'a b/c.py', 'unicode-\u00e9.py', 'a'.repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES)])(
  'accepts the normalized relative bundle path %s', (path) => expect(isWorkflowRelativePath(path)).toBe(true),
);

test.each(['', '/abs.py', './main.py', 'lib/./x.py', 'lib//x.py', 'lib/', '../escape.py', 'lib/../main.py', 'lib\\x.py', 'C:/x.py', 'stream.py:alt', 'nul\0.py', 'line\n.py', 'a'.repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES + 1)])(
  'rejects the ambiguous bundle path %j', (path) => expect(isWorkflowRelativePath(path)).toBe(false),
);

test('bounds paths by UTF-8 bytes rather than UTF-16 units', () => {
  const wide = '\u00e9'.repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES / 2);
  expect(isWorkflowRelativePath(wide)).toBe(true);
  expect(isWorkflowRelativePath(`${wide}x`)).toBe(false);
});

test('requires a relative Python entry and permits text assets', () => {
  expect(isWorkflowEntryPath('flows/main.py')).toBe(true);
  expect(isWorkflowEntryPath('../main.py')).toBe(false);
  expect(isWorkflowEntryPath('prompt.txt')).toBe(false);
  expect(isWorkflowRelativePath('prompt.txt')).toBe(true);
});
