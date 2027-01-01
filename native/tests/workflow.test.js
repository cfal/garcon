import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

const previewJobs = Object.entries(workflow.jobs)
  .filter(([id]) => ['desktop', 'android', 'ios'].includes(id))
  .map(([, job]) => job);

test('iOS simulator jobs use macOS 15 and device archives use Xcode 27 without Rust', () => {
  for (const id of ['ios', 'ios-upgrade']) {
    const job = workflow.jobs[id];
    expect(job['runs-on']).toBe('macos-15');
    expect(job['timeout-minutes']).toBe(90);
    expect(job.steps.some(step => step.name === 'Select newest installed Xcode 27')).toBe(false);
  }
  expect(JSON.stringify(workflow.jobs.ios)).not.toMatch(/rust-cache|rust-toolchain|tauri ios|bun run build/);
  const device = workflow.jobs['ios-device'];
  expect(device['runs-on']).toBe('xcode-27');
  expect(device.steps.some(step => step.name === 'Select newest installed Xcode 27')).toBe(true);
  const launchDiagnostics = workflow.jobs.ios.steps.find(step => step.with?.name === 'native-ios-launch');
  expect(launchDiagnostics['if']).toBe('always()');
  expect(launchDiagnostics.with.path).toContain('native/artifacts/*.xcresult');
  expect(workflow.jobs.ios.steps.some(step => step.with?.name === 'garcon-native-ios-simulator')).toBe(true);
  const { steps } = workflow.jobs['ios-upgrade'];
  const build = steps.findIndex(step => step.run?.includes('tauri ios build'));
  const smokeUpgrade = steps.findIndex(step => step.run === 'bun scripts/smoke-ios-upgrade.js');
  expect(steps[build].run).toContain('cd "$RUNNER_TEMP/$source/native"');
  for (const [id, commit] of [['baseline', '159aefc988'], ['legacy', '2f7c8628e1']]) {
    const restore = steps.findIndex(step => step.id === id);
    expect(steps[restore].uses).toBe('actions/cache/restore@v4');
    expect(steps[restore].with.key).toBe('ios-tauri-baseline-' + commit);
    expect(steps.find(step => step.with?.path === id).with['persist-credentials']).toBe(false);
    expect(restore).toBeLessThan(build);
    const save = steps.findIndex(step => step.uses === 'actions/cache/save@v4' && step.with.path === steps[restore].with.path);
    expect(save).toBeGreaterThan(build);
    expect(save).toBeLessThan(smokeUpgrade);
    expect(steps[save].if).toBe("steps." + id + ".outputs.cache-hit != 'true'");
  }
});

test('iOS simulator smoke is gated on the archive and precedes validation and upload', () => {
  const { steps } = workflow.jobs.ios;
  const index = name => steps.findIndex(step => step.name === name);
  expect(index('Archive simulator app')).toBeLessThan(index('Run Swift and launcher tests in isolated simulators'));
  expect(index('Run Swift and launcher tests in isolated simulators')).toBeLessThan(index('Validate simulator archive'));
  expect(index('Validate simulator archive')).toBeLessThan(index('Upload simulator app'));
  const smoke = steps[index('Run Swift and launcher tests in isolated simulators')];
  expect(smoke.if).toBeUndefined();
  expect(smoke['timeout-minutes']).toBe(45);
  expect(smoke['continue-on-error']).toBeUndefined();
  for (const name of ['Validate simulator archive', 'Upload simulator app']) {
    const step = steps[index(name)];
    expect(step.if).toBeUndefined();
    expect(step['continue-on-error']).toBeUndefined();
  }
  expect(workflow.jobs.ios['continue-on-error']).toBeUndefined();
  expect(steps[index('Upload simulator app')].with['if-no-files-found']).toBe('error');
});

test('Android verifies both formats and exercises debug and minified hosts before upload', () => {
  const job = workflow.jobs.android;
  expect(job['runs-on']).toBe('ubuntu-24.04');
  expect(JSON.stringify(job)).not.toMatch(/rust|cargo|ndk|tauri|bun run build/i);
  const steps = job.steps.map(step => step.run ?? step.with?.script ?? '');
  const buildIndex = steps.findIndex(step => step.includes(':app:testDebugUnitTest'));
  const build = steps[buildIndex];
  let previous = -1;
  for (const task of [':app:testDebugUnitTest', ':app:lintRelease', ':app:assembleRelease', ':app:bundleRelease',
    ':app:assembleDebug', ':app:assembleDebugAndroidTest']) {
    const index = build.indexOf(task);
    expect(index, task).toBeGreaterThan(previous);
    previous = index;
  }
  expect(build.split(':app:')).toHaveLength(7);
  const verify = steps.findIndex(step => step === 'bun scripts/verify-android-release.ts');
  const emulator = job.steps.findIndex(step => step.uses === 'reactivecircus/android-emulator-runner@v2');
  expect(buildIndex).toBeGreaterThan(steps.findIndex(step => step.includes('platforms;android-37.0')));
  expect(verify).toBeGreaterThan(buildIndex);
  expect(emulator).toBeGreaterThan(verify);
  const device = job.steps[emulator].with.script;
  expect(device.indexOf(':app:connectedDebugAndroidTest')).toBeGreaterThan(-1);
  expect(device.indexOf('bun scripts/android-r8-smoke.ts')).toBeGreaterThan(device.indexOf(':app:connectedDebugAndroidTest'));
  expect(steps.some(step => step.includes('distribution preview android'))).toBe(false);
  expect(steps.some(step => step.includes('bun install'))).toBe(false);
  expect(job.steps.find(step => step.name === 'Upload debug APK').with.path).toBe('native/android/app/build/outputs/apk/debug/*.apk');
});

test('Linux desktop CI lints the native host after building launcher assets', () => {
  const { steps } = workflow.jobs.desktop;
  const launcher = steps.findIndex(step => step.name === 'Build launcher and icons');
  expect(launcher).toBeGreaterThanOrEqual(0);
  expect(steps[launcher + 1]).toMatchObject({
    name: 'Lint the desktop native host',
    run: 'cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings',
  });
  expect(steps[launcher + 1].if).toBeUndefined();
  const packages = steps.findIndex(step => step.name === 'Build native packages');
  expect(packages).toBeGreaterThan(launcher);
  const check = steps[packages + 1];
  expect(check.if).toBe("runner.os == 'macOS'");
  expect(check.run).toContain('plutil -extract NSAppTransportSecurity.NSAllowsArbitraryLoadsInWebContent raw');
  expect(check.run).toContain('= true');
});

test('CI builds all five platform families without distribution secrets', () => {
  const desktop = workflow.jobs.desktop.strategy.matrix.include;
  expect(desktop.map(row => row.target)).toEqual([
    'x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc',
    'aarch64-apple-darwin', 'x86_64-apple-darwin',
  ]);
  expect(desktop.filter(row => row.target.endsWith('-apple-darwin')).map(row => row.runner)).toEqual(['macos-15', 'macos-15-intel']);
  expect(workflow.permissions).toEqual({ contents: 'read' });
  for (const trigger of [workflow.on.push, workflow.on.pull_request]) {
    expect(trigger.paths).toContain('web/src/app.html');
    expect(trigger.paths).toContain('web/src/lib/native/**');
    expect(trigger.paths).toContain('contract/ws-auth.ts');
    expect(trigger.paths).toContain('bunfig.toml');
    expect(trigger.paths).not.toContain('codemagic.yaml');
    expect(trigger.paths).toContain('docs/brand/garcon-jade.svg');
  }
  const ios = workflow.jobs.ios.steps.find(step => step.name === 'Build unsigned simulator app');
  expect(ios.run).toContain('ios/build/App');
  expect(ios.run).toContain('CODE_SIGNING_ALLOWED=NO');
  expect(read('../../.github/workflows/native-app.yml')).not.toContain('secrets.');
  const device = workflow.jobs['ios-device'];
  expect(device.env).toBeUndefined();
  const selectXcode = device.steps.find(step => step.name === 'Select newest installed Xcode 27');
  if (process.platform !== 'win32') {
    const apps = mkdtempSync(resolve(tmpdir(), 'garcon-xcode-select-'));
    try {
      const envFile = resolve(apps, 'github.env');
      const select = () => Bun.spawnSync(['bash', '-c', `
find() { shift; command find "$APPS" "$@"; }
${selectXcode.run}`], { env: { ...process.env, APPS: apps, GITHUB_ENV: envFile } });
      for (const name of ['27.3_beta', '27.3_RC', '27.3_Release_Candidate', '28']) {
        mkdirSync(resolve(apps, `Xcode_${name}.app/Contents/Developer`), { recursive: true });
      }
      const absent = select();
      expect(absent.exitCode).toBe(1);
      expect(absent.stderr.toString()).toContain('No Xcode 27 installation found');
      for (const names of [['27'], ['27.0', '27.1', '27.2']]) {
        for (const name of names) mkdirSync(resolve(apps, `Xcode_${name}.app/Contents/Developer`), { recursive: true });
        rmSync(envFile, { force: true });
        const check = select();
        const expected = resolve(apps, `Xcode_${names.at(-1)}.app/Contents/Developer`);
        expect(check.exitCode, check.stderr.toString()).toBe(0);
        expect(check.stdout.toString()).toBe('');
        expect(readFileSync(envFile, 'utf8').trim()).toBe('DEVELOPER_DIR=' + expected);
      }
    } finally {
      rmSync(apps, { recursive: true });
    }
  }
  expect(device.steps.at(-1).run).toBe('bun native/scripts/ios-simulator.js');
  expect(device.steps.at(-2).run).toBe('bun native/scripts/ios-device.ts');
  expect(device.steps.some(step => step.run === 'bash native/scripts/ios-prepare.sh')).toBe(true);
  expect(JSON.stringify(device)).not.toContain('RELEASE_ENV="$GITHUB_ENV"');
  expect(JSON.stringify(device)).not.toMatch(/upload-artifact|signing|secrets\./);
  expect(device.steps.some(step => step.run?.includes('-archivePath native/ios/build/Garcon.xcarchive CODE_SIGNING_ALLOWED=NO'))).toBe(true);
  for (const job of previewJobs) {
    expect(job['continue-on-error']).toBeUndefined();
    const upload = job.steps.find(step => step.uses === 'actions/upload-artifact@v4');
    expect(upload.with['if-no-files-found']).toBe('error');
  }
});

test('mobile safety and artifact gates precede uploads without signing secrets', () => {
  for (const job of previewJobs.filter(job => job !== workflow.jobs.android)) {
    const steps = job.steps;
    const upload = steps.findIndex(step => step.uses === 'actions/upload-artifact@v4');
    const validate = steps.findIndex(step => step.run?.includes('distribution preview'));
    expect(validate).toBeGreaterThan(-1);
    expect(validate).toBeLessThan(upload);
  }
  const android = workflow.jobs.android.steps;
  expect(android.find(step => step.name === 'Upload debug APK').with.name).toBe('native-android-debug');
  expect(android.find(step => step.if === 'always()').with.name).toBe('native-android-safety');
  expect(workflow.jobs.ios.steps.find(step => step.name === 'Run Swift and launcher tests in isolated simulators').run).toContain('test:ios-launch');
});

const recordingJobs = { desktop: ['linux'], android: ['android'], ios: ['iphone', 'ipad'] };
const clipsWorkflow = Bun.YAML.parse(read('../../.github/workflows/native-clips.yml'));
const comment = clipsWorkflow.jobs['native-clip-comment'];

test('only Linux desktop PR capture needs ffmpeg', () => {
  for (const job of Object.keys(recordingJobs)) {
    const steps = workflow.jobs[job].steps;
    expect(JSON.stringify(steps)).not.toMatch(/ffprobe|brew install ffmpeg/);
    const installs = steps.filter(step => step.run?.includes('ffmpeg'));
    expect(installs).toHaveLength(job === 'desktop' ? 1 : 0);
    if (job === 'desktop') {
      expect(installs[0].if).toBe("github.event_name == 'pull_request' && runner.os == 'Linux'");
      expect(installs[0]['timeout-minutes']).toBe(5);
      expect(installs[0]['continue-on-error']).toBe(true);
    }
  }
});

test('only PR smoke steps enable recording and only completed clips get direct uploads', () => {
  for (const [job, platforms] of Object.entries(recordingJobs)) {
    const { steps } = workflow.jobs[job];
    const smoke = steps.filter(step => step.env?.GARCON_NATIVE_RECORD_DIR);
    expect(smoke).toHaveLength(1);
    expect(smoke[0].env.GARCON_NATIVE_RECORD_DIR).toContain("github.event_name == 'pull_request'");
    expect(smoke[0].run ?? smoke[0].with.script).toMatch(/smoke-x11|test:ios-launch|android-r8-smoke/);
    const clips = steps.find(step => step.id === 'clips');
    expect(clips.if).toContain("always() && github.event_name == 'pull_request'");
    expect(clips.env.HEAD_SHA).toBe('${{ github.event.pull_request.head.sha }}');
    expect(steps.indexOf(clips)).toBeGreaterThan(steps.indexOf(smoke[0]));
    for (const platform of platforms) {
      const upload = steps.find(step => step.id === 'upload_' + platform);
      expect(upload.uses).toBe('actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9');
      expect(upload.if).toBe(`always() && steps.clips.outputs.${platform} != ''`);
      expect(upload['continue-on-error']).toBe(true);
      expect(upload.with).toEqual({
        path: '${{ runner.temp }}/${{ steps.clips.outputs.' + platform + ' }}',
        archive: false, 'retention-days': 14,
      });
      const summary = steps.find(step => step.env?.CLIP_URL?.includes(upload.id + '.outputs.artifact-url'));
      expect(summary.if).toBe(`always() && steps.${upload.id}.outputs.artifact-url != ''`);
      expect(summary.run).toContain('$GITHUB_STEP_SUMMARY');
    }
  }
});

test.skipIf(process.platform !== 'linux')('clip staging binds files to the PR head and ignores missing or empty recordings', () => {
  const dir = mkdtempSync(resolve(tmpdir(), 'native-clips-'));
  try {
    const clips = resolve(dir, 'native-recordings');
    mkdirSync(clips);
    writeFileSync(resolve(clips, 'iphone.mp4'), 'valid');
    writeFileSync(resolve(clips, 'ipad.mp4'), '');
    const output = resolve(dir, 'outputs');
    const step = workflow.jobs.ios.steps.find(step => step.id === 'clips');
    const result = Bun.spawnSync(['bash', '-eo', 'pipefail', '-c', step.run], {
      env: { RUNNER_TEMP: dir, HEAD_SHA: 'abc1234', GITHUB_RUN_ATTEMPT: '3', GITHUB_OUTPUT: output, PATH: process.env.PATH },
    });
    expect(result.exitCode, result.stderr.toString()).toBe(0);
    expect(readFileSync(output, 'utf8')).toBe('iphone=native-iphone-abc1234-3.mp4\n');
    expect(readFileSync(resolve(dir, 'native-iphone-abc1234-3.mp4'), 'utf8')).toBe('valid');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

function permissionLevel(permissions, scope) {
  if (permissions === 'write-all') return 2;
  if (permissions === 'read-all') return 1;
  return ['none', 'read', 'write'].indexOf(permissions?.[scope] ?? 'none');
}

test('reusable workflow jobs stay within the calling job permissions', () => {
  const directory = resolve(import.meta.dir, '../../.github/workflows');
  const calls = [];
  for (const name of new Bun.Glob('*.{yml,yaml}').scanSync(directory)) {
    const caller = Bun.YAML.parse(readFileSync(resolve(directory, name), 'utf8'));
    for (const job of Object.values(caller.jobs)) {
      if (!job.uses?.startsWith('./.github/workflows/')) continue;
      calls.push(job.uses);
      const granted = job.permissions ?? caller.permissions;
      const called = Bun.YAML.parse(read('../../' + job.uses));
      for (const [id, nested] of Object.entries(called.jobs)) {
        const requested = nested.permissions ?? called.permissions;
        if (!requested) continue;
        const scopes = typeof requested === 'string' ? ['*'] : Object.keys(requested);
        for (const scope of scopes) {
          expect(permissionLevel(requested, scope), `${name} calls ${job.uses} / ${id} / ${scope}`)
            .toBeLessThanOrEqual(permissionLevel(granted, scope));
        }
      }
    }
  }
  expect(calls).toContain('./.github/workflows/native-app.yml');
});

test('the native comment has no checkout, limited permissions and a same-repository PR gate', () => {
  expect(workflow.jobs['native-clip-comment']).toBeUndefined();
  expect(clipsWorkflow.on).toEqual({ workflow_run: { workflows: [workflow.name], types: ['completed'] } });
  expect(clipsWorkflow.permissions).toEqual({ actions: 'read', 'pull-requests': 'write' });
  expect(comment.if).toContain("github.event.workflow_run.event == 'pull_request'");
  expect(comment.if).toContain("github.event.workflow_run.path == '.github/workflows/native-app.yml'");
  expect(comment.if).toContain('github.event.workflow_run.head_repository.full_name == github.repository');
  expect(comment.if).toContain("github.event.workflow_run.actor.login != 'dependabot[bot]'");
  expect(comment.if).toContain('github.event.workflow_run.pull_requests[0].number');
  expect(comment.steps[0].env).toEqual({
    GH_TOKEN: '${{ github.token }}', PR_NUMBER: '${{ github.event.workflow_run.pull_requests[0].number }}',
    HEAD_SHA: '${{ github.event.workflow_run.head_sha }}', SOURCE_RUN: '${{ github.event.workflow_run.id }}',
  });
  expect(comment.steps).toHaveLength(1);
  expect(comment.steps[0].uses).toBeUndefined();
  expect(comment.steps[0].run).not.toContain('${{');
});

test('native comment rows use the expanded workflow job names', () => {
  const names = Object.values(workflow.jobs).flatMap(job => {
    const matrix = job.strategy?.matrix.include;
    return matrix ? matrix.map(entry => job.name.replace('${{ matrix.target }}', entry.target)) : [job.name];
  });
  const rows = comment.steps[0].run.split('\n').filter(line => line.trimStart().startsWith('row '));
  expect(rows).toHaveLength(7);
  for (const row of rows) {
    const match = /^\s*row (?:'[^']+'|\S+) '([^']+)' /.exec(row);
    expect(names, row).toContain(match?.[1]);
  }
});

function simulateComment(head, previous, repo = 'owner/project', login = 'author', state = 'open') {
  const result = Bun.spawnSync(['bash', '-eo', 'pipefail', '-c', `
gh() {
  case "$2" in
    */runs/42/jobs*) echo '[
      {"name":"Desktop (x86_64-unknown-linux-gnu)","conclusion":"failure","run_attempt":2,"started_at":"2027-01-01T12:00:00Z","completed_at":"2027-01-01T12:10:00Z"},
      {"name":"Android Kotlin app and safety regressions","conclusion":"failure","run_attempt":2,"started_at":"2027-01-01T12:00:00Z","completed_at":"2027-01-01T12:20:00Z"},
      {"name":"iOS unsigned simulator app","conclusion":"success","run_attempt":2,"started_at":"2027-01-01T10:00:00Z","completed_at":"2027-01-01T10:30:00Z"}
    ]' ;;
    */runs/42/artifacts*) echo '[
      {"name":"native-linux-abc-1.mp4","id":14,"expired":false,"created_at":"2027-01-01T10:05:00Z"},
      {"name":"native-linux-abc-2.mp4","id":15,"expired":false,"created_at":"2027-01-01T12:05:00Z"},
      {"name":"native-android-abc-1.mp4","id":18,"expired":false,"created_at":"2027-01-01T10:10:00Z"},
      {"name":"native-iphone-def-1.mp4","id":16,"expired":false,"created_at":"2027-01-01T10:20:00Z"},
      {"name":"native-iphone-abc-1.mp4","id":19,"expired":false,"created_at":"2027-01-01T10:20:00Z"},
      {"name":"native-ipad-abc-1.mp4","id":17,"expired":true,"created_at":"2027-01-01T10:25:00Z"}
    ]' ;;
    --paginate) echo "$PREVIOUS" ;;
    */pulls/*) echo "$CURRENT" ;;
    --method) echo "$*" ;;
    *) exit 1 ;;
  esac
}
${comment.steps[0].run}`], {
    env: {
      PATH: process.env.PATH, CURRENT: JSON.stringify({ state, user: { login }, head: { sha: head, repo: { full_name: repo } } }), HEAD_SHA: 'abc', PREVIOUS: JSON.stringify(previous),
      GITHUB_REPOSITORY: 'owner/project', GITHUB_SERVER_URL: 'https://example.test', SOURCE_RUN: '42', GITHUB_RUN_ID: '97', PR_NUMBER: '7',
    },
  });
  expect(result.exitCode, result.stderr.toString()).toBe(0);
  return result.stdout.toString();
}

test.skipIf(process.platform !== 'linux')('the comment links current artifacts, updates only its own marker and ignores stale heads', () => {
  const body = '<!-- garcon-native-recordings -->';
  const other = { id: 2, user: { login: 'someone' }, body };
  const ours = { id: 3, user: { login: 'github-actions[bot]' }, body };
  const created = simulateComment('abc', [other, { ...ours, body: null }]);
  expect(created).toContain('POST repos/owner/project/issues/7/comments');
  expect(created).toContain(body);
  expect(created).toContain('Linux | failure | [Watch](https://example.test/owner/project/actions/runs/42/artifacts/15)');
  expect(created).toContain('Android | failure | No clip available');
  expect(created).toContain('iPhone | success | [Watch](https://example.test/owner/project/actions/runs/42/artifacts/19)');
  expect(created).toContain('iPad | success | No clip available');
  expect(created).toContain('macOS (Intel) | unavailable | No desktop recording');
  expect(created).toContain('Windows | unavailable | No desktop recording');
  expect(simulateComment('abc', [other, ours])).toContain('PATCH repos/owner/project/issues/comments/3');
  expect(simulateComment('new-head', [ours])).toBe('');
  expect(simulateComment('abc', [ours], 'fork/project')).toBe('');
  expect(simulateComment('abc', [ours], 'owner/project', 'dependabot[bot]')).toBe('');
  expect(simulateComment('abc', [ours], 'owner/project', 'author', 'closed')).toBe('');
});
