import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { checkScreen, chooseSimulator, validateSimulatorMetadata } from '../scripts/ios-app.js';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

test('iOS simulator fixture exercises bridge denial and timeout recovery without immediate ready responses', () => {
  const smoke = read('../scripts/smoke-ios.js');
  const tests = read('ios/LauncherTests.swift');
  expect(smoke).toContain('host.version !== 1');
  expect(smoke).toContain('host.titlebar');
  expect(smoke).toContain('host.keyboard.setSteerShortcutActive');
  expect(smoke).toContain("internals.invoke('server_choices')");
  expect(smoke).toContain('lifecycle.requestReload');
  expect(smoke).toContain('requestServerChooser');
  expect(smoke).toContain('typeof host.closeWindow');
  expect(tests).toContain('if isIPad');
  expect(tests).toContain('Restored fixture');
  expect(tests).toContain('Close window');
  expect(smoke).toContain('return new Promise(() => {})');
  expect(smoke).toContain('stalledRequests >= 2');
  expect(smoke).toContain("'-resultBundlePath', bundle");
  const diagnostics = workflow.jobs.ios.steps.find(step => step.with?.name === 'native-ios-launch');
  expect(diagnostics.with.path).toContain('native/artifacts/*.xcresult');
  expect(smoke).not.toContain('reportReady');
  expect(smoke).not.toContain('Waiting for fixture');
  expect(tests).toContain('Connection not ready');
  expect(tests).toContain('waitForEnabled(retry, timeout: 25)');
  expect(tests).toContain('cancel.tap()');
  expect(tests).toContain('XCTWaiter.wait(for: [ready], timeout: timeout)');
  expect(tests).toContain('app.buttons["Open server"]');
  expect(tests).toContain('enterInitialURL(fixtureURL, into: input, clearWith: addServer)');
  expect(tests).not.toContain('input.typeText(fixtureURL)');
  const initial = tests.match(/func enterInitialURL\([\s\S]*?\n    }/)?.[0] ?? '';
  expect(initial).toContain('reset.tap()');
  expect(initial).toMatch(/XCTAssertEqual\(field.value as\? String, url\)\s*}$/);
  expect(tests).toMatch(/addServer\.tap\(\)\s*waitForEnabled\(input, timeout: 15\)\s*input\.typeText\(stalledURL\)\s*let stalledTyped = XCTNSPredicateExpectation\(predicate: NSPredicate\(format: "value == %@", stalledURL\), object: input\)/);
  expect(tests).toContain('XCTAssertEqual(XCTWaiter.wait(for: [stalledTyped], timeout: 5), .completed)');
  expect(tests).toContain('rotate(to: .landscapeLeft, settling: submit)');
  expect(tests).toContain('rotate(to: .portrait, settling: submit)');
  expect(tests).toContain('XCTAssertEqual(input.value as? String, fixtureURL)');
  expect(tests).not.toContain('app.swipeUp()');
});

test('iOS archive admission rejects device apps and stale versions', () => {
  const valid = { CFBundleIdentifier: 'com.garconcode.garcon', CFBundleShortVersionString: '0.3.4', CFBundleExecutable: 'Garcon', CFBundleSupportedPlatforms: ['iPhoneSimulator'] };
  validateSimulatorMetadata(valid, '0.3.4');
  for (const patch of [
    { CFBundleIdentifier: 'synthetic.other' }, { CFBundleShortVersionString: '0.0.0' },
    { CFBundleExecutable: 'Other' }, { CFBundleSupportedPlatforms: ['iPhoneOS'] },
    { CFBundleSupportedPlatforms: ['iPhoneSimulator', 'iPhoneOS'] }, { CFBundleSupportedPlatforms: undefined },
    { CFBundleSupportedPlatforms: { 0: 'iPhoneSimulator', length: 1 } },
  ]) expect(() => validateSimulatorMetadata({ ...valid, ...patch }, '0.3.4')).toThrow('simulator bundle');
});

test('simulator gate selects a supported iPhone type without using any existing device', () => {
  const makeRuntime = (version, isAvailable = true) => ({ version, isAvailable, identifier: `synthetic.iOS-${version}`, supportedDeviceTypes: [{ identifier: 'phone' }] });
  const catalog = {
    runtimes: [makeRuntime('17.3'), makeRuntime('17.4'), makeRuntime('17.10'), makeRuntime('26.1', false)],
    devicetypes: [{ identifier: 'other', name: 'iPhone unsupported' }, { identifier: 'phone', name: 'iPhone synthetic' }],
    devices: { ignored: [{ udid: 'existing-user-device' }] },
  };
  expect(chooseSimulator(catalog)).toEqual({ runtime: 'synthetic.iOS-17.10', deviceType: 'phone' });
  expect(() => chooseSimulator({ ...catalog, runtimes: [makeRuntime('17.3')] })).toThrow('No supported');
  expect(() => chooseSimulator({ ...catalog, devicetypes: [] })).toThrow('No compatible');
});

test('launcher screenshot checks distinguish uncovered safe areas from clipped controls', () => {
  const width = 100;
  const height = 200;
  const data = Buffer.alloc(width * height * 4, Buffer.from([20, 23, 25, 255]));
  const rectangle = (top, bottom, left, right, color) => {
    const pixel = Buffer.from(color);
    for (let y = top; y < bottom; y++) data.fill(pixel, (y * width + left) * 4, (y * width + right) * 4);
  };
  rectangle(20, 40, 10, 90, [32, 38, 42, 255]);
  rectangle(60, 80, 10, 90, [32, 38, 42, 255]);
  rectangle(100, 120, 10, 90, [9, 107, 75, 255]);
  const screen = () => ({ width, height, data: Buffer.from(data) });
  expect(() => checkScreen(screen())).not.toThrow();
  rectangle(180, 190, 0, width, [255, 255, 255, 255]);
  expect(() => checkScreen(screen())).toThrow('Uncovered safe area');
  rectangle(180, 190, 0, width, [20, 23, 25, 255]);
  for (const [left, rightInset] of [[0, 10], [10, 0], [1, 3], [3, 1], [2, 7], [7, 2]]) {
    rectangle(100, 120, 0, width, [20, 23, 25, 255]);
    rectangle(100, 120, left, width - rightInset, [9, 107, 75, 255]);
    expect(() => checkScreen(screen())).toThrow('Clipped control');
  }
  rectangle(100, 120, 0, width, [20, 23, 25, 255]);
  rectangle(100, 120, 2, width - 6, [9, 107, 75, 255]);
  expect(() => checkScreen(screen())).not.toThrow();
});
