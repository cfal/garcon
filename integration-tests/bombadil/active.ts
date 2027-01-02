import type { ActionTemplate } from '@antithesishq/bombadil/browser';
import type { Control } from './browser.js';

export interface StepSnapshot {
  stage: number;
  ready: boolean;
  chatId: string;
  documentWsOpen: boolean;
  composer: string;
  editor: string;
  focused: string;
  composerSelected: boolean;
  editorSelected: boolean;
  queueText: string;
  queues: string[][];
  controls: string[];
  scrollChanges: number;
  documents: number;
  reloadBaseline: number;
  drafts: Record<string, string>;
  panels: Array<{ chatId: string; text: string }>;
}

export type Step = (snapshot: StepSnapshot, next: number) => ActionTemplate[];

export interface ActiveStepContext {
  chatA: string;
  chatB: string;
  checkpoint: (next: number) => ActionTemplate;
  prepareReload: (next: number) => ActionTemplate;
  scroll: () => ActionTemplate;
  actOn: (control: Control, stage: number, owner?: string | null) => ActionTemplate;
  typeStep: (value: string, target: 'composer' | 'editor', owner?: string) => Step;
}

export const ACTIVE_STEP_COUNT = 27;

export function buildActiveSteps(h: ActiveStepContext): Step[] {
  const waitUntil = (predicate: (snapshot: StepSnapshot) => boolean): Step =>
    (snapshot, next) => predicate(snapshot) ? [h.checkpoint(next)] : ['Wait'];
  const clickOwned = (control: Control, owner: string): Step =>
    (_snapshot, next) => [h.actOn(control, next, owner)];
  const goChat = (target: 'chatA' | 'chatB'): Step => (snapshot, next) => {
    if (snapshot.controls.includes(target)) return [h.actOn(target, next, null)];
    if (snapshot.controls.includes('drawer')) return [h.actOn('drawer', snapshot.stage, null)];
    return ['Wait'];
  };
  const hasPanelReply = (text: string) => (snapshot: StepSnapshot): boolean => {
    const needle = `echo:${text}`.replace(/\s/g, '');
    return snapshot.panels.some(panel => panel.chatId === h.chatA && panel.text.replace(/\s/g, '').includes(needle));
  };

  return [
    waitUntil(s => s.ready && s.chatId === h.chatA && s.documentWsOpen && s.controls.includes('stop')),
    (s, next) => s.scrollChanges > 0 ? [h.checkpoint(next)] : [h.scroll()],
    h.typeStep('draftAlpha', 'composer', h.chatA),
    waitUntil(s => s.drafts[h.chatA] === 'draftAlpha'),
    goChat('chatB'),
    waitUntil(s => s.ready && s.chatId === h.chatB && s.documentWsOpen && s.composer === ''),
    h.typeStep('draftBravo', 'composer', h.chatB),
    waitUntil(s => s.drafts[h.chatB] === 'draftBravo'),
    goChat('chatA'),
    waitUntil(s => s.ready && s.chatId === h.chatA && s.documentWsOpen && s.composer === 'draftAlpha' && s.drafts[h.chatB] === 'draftBravo'),
    h.typeStep('activequeue', 'composer', h.chatA),
    clickOwned('queue', h.chatA),
    waitUntil(s => s.queueText.includes('activequeue') && s.composer === ''),
    clickOwned('edit', h.chatA),
    waitUntil(s => s.controls.includes('editor')),
    h.typeStep('activeedited', 'editor', h.chatA),
    clickOwned('save', h.chatA),
    waitUntil(s => s.queueText.includes('activeedited') && !s.queueText.includes('activequeue') && !s.controls.includes('editor')),
    (_s, next) => [h.prepareReload(next)],
    (s, next) => s.documents <= s.reloadBaseline ? ['Reload'] : [h.checkpoint(next)],
    waitUntil(s => s.documents > s.reloadBaseline && s.ready && s.chatId === h.chatA && s.documentWsOpen
      && s.controls.includes('stop') && s.queueText.includes('activeedited')),
    clickOwned('stop', h.chatA),
    waitUntil(s => !s.controls.includes('stop') && s.queueText.includes('activeedited')),
    h.typeStep('draftAlphaFinal', 'composer', h.chatA),
    waitUntil(s => s.drafts[h.chatA] === 'draftAlphaFinal' && s.drafts[h.chatB] === 'draftBravo'),
    clickOwned('resumeQueue', h.chatA),
    waitUntil(s => s.queues.every(q => q.length === 0) && !s.controls.includes('stop') && s.controls.includes('send')
      && hasPanelReply('activeheld\n\nactiveedited')(s) && s.composer === 'draftAlphaFinal'
      && s.drafts[h.chatA] === 'draftAlphaFinal' && s.drafts[h.chatB] === 'draftBravo'),
  ];
}
