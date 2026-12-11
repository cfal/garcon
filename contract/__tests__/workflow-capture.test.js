import { expect, test } from 'bun:test';
import { isWorkflowRelativePath } from '../workflow-capture.js';
import { WORKFLOW_MAX_BUNDLE_PATH_BYTES } from '../workflow-types.js';

test.each(['main.lua', 'lib/helper.lua', '..hidden/x.lua', 'a b/c.lua', 'unicode-\u00e9.lua', 'a'.repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES)])(
  'accepts the normalized relative bundle path %s', (path) => expect(isWorkflowRelativePath(path)).toBe(true),
);

test.each(['', '/abs.lua', './main.lua', 'lib/./x.lua', 'lib//x.lua', 'lib/', '../escape.lua', 'lib/../main.lua', 'lib\\x.lua', 'C:/x.lua', 'stream.lua:alt', 'nul\0.lua', 'line\n.lua', 'a'.repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES + 1)])(
  'rejects the ambiguous bundle path %j', (path) => expect(isWorkflowRelativePath(path)).toBe(false),
);

test('bounds paths by UTF-8 bytes rather than UTF-16 units', () => {
  const wide = '\u00e9'.repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES / 2);
  expect(isWorkflowRelativePath(wide)).toBe(true);
  expect(isWorkflowRelativePath(`${wide}x`)).toBe(false);
});
