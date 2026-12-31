import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
import { instrumentGradle, prepareAndroidTests } from '../scripts/prepare-android-tests.js';

const root = resolve(import.meta.dir, '..');
const workflow = Bun.YAML.parse(await readFile(resolve(root, '../.github/workflows/native-app.yml'), 'utf8'));

async function temporary(run) {
  const parent = process.env.TMPDIR ?? resolve(homedir(), 'tmp');
  await mkdir(parent, { recursive: true });
  const path = await mkdtemp(resolve(parent, 'native-gate-'));
  try { await run(path); } finally { await rm(path, { recursive: true, force: true }); }
}

test('Android instrumentation survives regeneration without changing the production host', async () => {
  const source = 'plugins { id("com.android.application") }\nandroid { namespace = "com.garconcode.garcon" }\n';
  expect(instrumentGradle(instrumentGradle(source))).toBe(instrumentGradle(source));
  expect(() => instrumentGradle('android { namespace = "another.app" }')).toThrow('Unexpected generated Android project');
  await temporary(async app => {
    await writeFile(resolve(app, 'build.gradle.kts'), source);
    await prepareAndroidTests(app);
    await prepareAndroidTests(app);
    expect(await readFile(resolve(app, 'build.gradle.kts'), 'utf8')).toBe(instrumentGradle(source));
    for (const [from, to] of [
      ['guard-tests.gradle.kts', 'guard-tests.gradle.kts'],
      ['NavigationBoundaryTest.kt', 'src/androidTest/java/com/garconcode/garcon/NavigationBoundaryTest.kt'],
    ]) {
      expect(await readFile(resolve(app, to), 'utf8')).toBe(await readFile(resolve(root, 'android-tests', from), 'utf8'));
    }
  });
});

test.skipIf(process.platform !== 'linux')('Android CI installs the Gradle mirror before building the APK', async () => {
  const { defaults, steps } = workflow.jobs.android;
  const script = 'scripts/android-ci.init.gradle';
  const install = steps.findIndex(step => step.run?.includes(script));
  expect(install).toBeGreaterThanOrEqual(0);
  expect(install).toBeLessThan(steps.findIndex(step => step.run?.includes('tauri android build')));

  const cwd = resolve(root, '..', defaults.run['working-directory']);
  const expected = await readFile(resolve(root, script), 'utf8');
  await temporary(async home => {
    for (const gradleUserHome of [undefined, resolve(home, 'custom')]) {
      const result = Bun.spawnSync(['bash', '-ec', steps[install].run], {
        cwd, env: { PATH: process.env.PATH, HOME: home, GRADLE_USER_HOME: gradleUserHome },
      });
      expect(result.exitCode, result.stderr.toString()).toBe(0);
      const installed = resolve(gradleUserHome ?? resolve(home, '.gradle'), 'init.d/garcon-android.gradle');
      expect(await readFile(installed, 'utf8')).toBe(expected);
    }
  });
});

const androidRoot = resolve(root, 'android');

test('standalone Android pins the official Gradle 9.6.1 wrapper and distribution', async () => {
  const wrapper = resolve(androidRoot, 'gradle/wrapper');
  const jar = await readFile(resolve(wrapper, 'gradle-wrapper.jar'));
  expect(createHash('sha256').update(jar).digest('hex')).toBe('497c8c2a7e5031f6aa847f88104aa80a93532ec32ee17bdb8d1d2f67a194a9c7');
  const properties = await readFile(resolve(wrapper, 'gradle-wrapper.properties'), 'utf8');
  expect(properties.match(/^distributionUrl=.*$/gm)).toEqual(['distributionUrl=https\\://services.gradle.org/distributions/gradle-9.6.1-bin.zip']);
  expect(properties.match(/^distributionSha256Sum=.*$/gm)).toEqual(['distributionSha256Sum=9c0f7faeeb306cb14e4279a3e084ca6b596894089a0638e68a07c945a32c9e14']);
});

test('Android core runs without platform URL or Android types and sources are comment-free', async () => {
  const files = new Bun.Glob('**/*.{kt,kts,xml,properties,toml,bat}');
  const core = new Set();
  for (const path of ['gradlew', ...files.scanSync({ cwd: androidRoot })]) {
    const relative = path.replaceAll('\\', '/');
    if (relative === 'local.properties' || relative.startsWith('app/build/') || relative.startsWith('build/')) continue;
    const source = await readFile(resolve(androidRoot, path), 'utf8');
    expect(source, path).not.toMatch(/<!--|\/\*|^\s*(?:#(?!\!)|@?rem\s|::)|(?:^|\s)\/\//im);
    if (/\/(policy|store)\/.*\.kt$|\/session\/ConnectionState\.kt$/.test(relative)) {
      core.add(relative.split('/').at(-2));
      expect(source, path).not.toMatch(/\b(?:android|java\.net)\./);
    }
  }
  expect([...core].sort()).toEqual(['policy', 'session', 'store']);
});
