import type { AcceptanceBackend, AcceptanceViewport } from './catalog.js';

export interface AcceptanceResult {
  id: string;
  title: string;
  expectation: string;
  viewport: AcceptanceViewport;
  backend: AcceptanceBackend;
  browserVersion: string | null;
  result: 'passed' | 'failed';
  durationMs: number;
  clip: string | null;
  error: string | null;
}

export interface AcceptanceReport {
  scenarios: AcceptanceResult[];
}

const errors = [
  'Missing or incomplete Playwright WebM segment',
  'Invalid video duration or dimensions',
  'Timed out decoding recorded video',
  'Timed out stopping recorded video',
  'Timed out validating recorded video',
  'Recorded video decode error',
  'Blank recorded frame',
  'Unexpected browser errors',
  'Steering was queued',
  'Chromium fixture cleanup failed',
];

export function reportError(error: unknown, phase: string): string {
  const message = error instanceof Error ? error.message : '';
  const known = errors.find(description => message.includes(description));
  const assertion = message.match(/\b(toBe|toEqual|toBeVisible|toBeHidden|toBeInViewport|toHaveCount|toHaveValue|toHaveText|toBeFocused|toHaveAttribute|toMatchObject)\(/);
  const reason = known ?? (assertion ? `${assertion[1]} assertion failed`
    : /timed out|timeout/i.test(message) ? 'Timeout' : 'Failure');
  return `${reason} while ${phase}`;
}
