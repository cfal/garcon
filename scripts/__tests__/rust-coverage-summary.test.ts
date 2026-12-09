import { expect, test } from 'bun:test';
import { markdownTable, percent, summariseByCrate } from '../rust-coverage-summary.ts';

function file(filename: string, lines: [number, number], functions: [number, number], regions: [number, number]) {
  const counts = ([count, covered]: [number, number]) => ({ count, covered, percent: 0 });
  return { filename, summary: { lines: counts(lines), functions: counts(functions), regions: counts(regions) } };
}

function report(files: unknown[]) {
  return { type: 'llvm.coverage.json.export', version: '2.0.1', data: [{ files, totals: {} }] };
}

test('groups covered files by workspace crate and ignores files outside crates', () => {
  const crates = summariseByCrate(report([
    file('/work/crates/garcon/crates/garcon-link/src/rpc.rs', [100, 80], [10, 9], [200, 150]),
    file('/work/crates/garcon/crates/garcon-base/src/lib.rs', [10, 0], [2, 0], [20, 0]),
    file('/work/crates/garcon/crates/garcon-link/src/rpc_lane.rs', [50, 50], [5, 5], [60, 60]),
    file('/work/crates/garcon/crates/garcon-tls/src/lib.rs', [4, 2], [1, 1], [8, 4]),
    file('/work/crates/other/crates/foreign/src/lib.rs', [7, 7], [1, 1], [7, 7]),
    file('/home/runner/.cargo/registry/src/index/crates/serde/src/lib.rs', [999, 1], [9, 1], [999, 1]),
  ]), '/work/crates/garcon/');
  expect(crates.map(entry => [entry.crate, entry.files, entry.lines, entry.functions, entry.regions])).toEqual([
    ['garcon-base', 1, { count: 10, covered: 0 }, { count: 2, covered: 0 }, { count: 20, covered: 0 }],
    ['garcon-link', 2, { count: 150, covered: 130 }, { count: 15, covered: 14 }, { count: 260, covered: 210 }],
    ['garcon-tls', 1, { count: 4, covered: 2 }, { count: 1, covered: 1 }, { count: 8, covered: 4 }],
  ]);
});

test('reads Windows paths relative to a Windows workspace root', () => {
  const crates = summariseByCrate(report([
    file('C:\\work\\garcon\\crates\\garcon-tls\\src\\lib.rs', [4, 2], [1, 1], [8, 4]),
  ]), 'C:\\work\\garcon');
  expect(crates.map(entry => [entry.crate, entry.lines])).toEqual([['garcon-tls', { count: 4, covered: 2 }]]);
});

test('renders one row per crate and a workspace total', () => {
  const table = markdownTable(summariseByCrate(report([
    file('/w/crates/a/src/lib.rs', [3, 1], [0, 0], [4, 4]),
    file('/w/crates/b/src/lib.rs', [1, 1], [2, 1], [4, 0]),
  ]), '/w'));
  expect(table).toContain('| a | 1 | 33.3% (1/3) | - (0/0) | 100.0% (4/4) |');
  expect(table).toContain('| b | 1 | 100.0% (1/1) | 50.0% (1/2) | 0.0% (0/4) |');
  expect(table).toContain('| **workspace** | 2 | 50.0% (2/4) | 50.0% (1/2) | 50.0% (4/8) |');
  expect(percent({ count: 0, covered: 0 })).toBe('-');
});

test('rejects a report that is not a single llvm-cov export with counted files', () => {
  for (const value of [
    null,
    { type: 'other', data: [{ files: [] }] },
    { type: 'llvm.coverage.json.export', data: [] },
    { type: 'llvm.coverage.json.export', data: [{ files: [] }, { files: [] }] },
    report([{ summary: {} }]),
    report([{ filename: '/w/crates/a/src/lib.rs', summary: { lines: { count: 1 } } }]),
  ]) {
    expect(() => summariseByCrate(value, '/w')).toThrow();
  }
});
