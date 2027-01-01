import { expect, test } from 'bun:test';
import { isLeftoverProcessArgs } from '../../bombadil/leftover-check.js';

test('leftover process check detects prior workspace Garcon and Bombadil processes and ignores unrelated ones', () => {
  const ws = '/work/garcon';
  expect(isLeftoverProcessArgs([`${ws}/target/release/garcon-controller`, '--port', '0'], ws)).toBe(true);
  expect(isLeftoverProcessArgs([`${ws}/target/release/garcon-executor`, '--managed-local'], ws)).toBe(true);
  expect(isLeftoverProcessArgs([`${ws}/integration-tests/node_modules/@antithesishq/bombadil/binaries/bombadil-linux-x64`, 'browser'], ws)).toBe(true);
  expect(isLeftoverProcessArgs(['/chrome/chrome', '--user-data-dir=/tmp/home/tmp/chrome_user_data_AbC'], ws)).toBe(true);
  expect(isLeftoverProcessArgs(['/work/other-stream/target/release/garcon-controller', '--port', '0'], ws)).toBe(false);
  expect(isLeftoverProcessArgs([`${ws}/target/release/garcon-controller`], undefined)).toBe(true);
  expect(isLeftoverProcessArgs(['bun', 'bombadil/leftover-check.ts'], ws)).toBe(false);
  expect(isLeftoverProcessArgs(['/usr/bin/grep', 'garcon-controller'], ws)).toBe(false);
  expect(isLeftoverProcessArgs(['/chrome/chrome', '--user-data-dir=/tmp/playwright_chromiumdev_profile-abc'], ws)).toBe(false);
  expect(isLeftoverProcessArgs(['bash', '-c', 'echo garcon-controller'], ws)).toBe(false);
});
