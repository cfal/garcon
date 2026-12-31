import { resolve } from 'node:path';

const root = resolve(import.meta.dir, '../..');
const { version } = await Bun.file(resolve(root, 'package.json')).json();
if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Invalid marketing version');
await Bun.write(resolve(root, 'native/ios/Config/Version.xcconfig'), `MARKETING_VERSION = ${version}\nCURRENT_PROJECT_VERSION = 1\n`);
const project = Bun.spawn(['xcodegen', 'generate', '--spec', 'native/ios/project.yml'], {
  cwd: root,
  stdout: 'inherit',
  stderr: 'inherit',
});
process.exitCode = await project.exited;
