import type { Campaign } from './browser.js';

export interface ViewportSize {
  width: number;
  height: number;
}

export const DESKTOP_VIEWPORT: ViewportSize = { width: 1440, height: 900 };
export const PHONE_VIEWPORT: ViewportSize = { width: 390, height: 844 };
export const SEED_TURNS_PER_CHAT = 8;

export interface CampaignCase {
  campaign: Campaign;
  instrument: boolean;
  viewport: ViewportSize;
  seconds: number;
  timeoutMs: number;
  title: string;
}

export const campaignCases: readonly CampaignCase[] = [
  {
    campaign: 'navigation', instrument: false, viewport: DESKTOP_VIEWPORT, seconds: 35, timeoutMs: 180_000,
    title: 'seeded navigation preserves canonical transcripts and dispatch counts',
  },
  {
    campaign: 'submission', instrument: false, viewport: DESKTOP_VIEWPORT, seconds: 35, timeoutMs: 180_000,
    title: 'click and Enter each dispatch exactly one committed turn',
  },
  {
    campaign: 'queue', instrument: false, viewport: DESKTOP_VIEWPORT, seconds: 60, timeoutMs: 180_000,
    title: 'held output survives reload; queue edits and removal precede targeted Stop',
  },
  {
    campaign: 'navigation', instrument: true, viewport: DESKTOP_VIEWPORT, seconds: 35, timeoutMs: 180_000,
    title: 'production Svelte assets remain usable with instrumentation',
  },
  {
    campaign: 'active', instrument: false, viewport: DESKTOP_VIEWPORT, seconds: 40, timeoutMs: 180_000,
    title: 'active turn survives chat switches, draft edits, queue edits, Stop and reload on desktop',
  },
  {
    campaign: 'active', instrument: false, viewport: PHONE_VIEWPORT, seconds: 45, timeoutMs: 180_000,
    title: 'active turn survives chat switches, draft edits, queue edits, Stop and reload on phone viewport',
  },
];

export const CAMPAIGN_IDS = ['navigation', 'submission', 'queue', 'active'] as const;
export const EXECUTION_BACKENDS = ['local', 'remote-controller-dials', 'remote-executor-dials'] as const;
export type ReplayBackend = typeof EXECUTION_BACKENDS[number];
