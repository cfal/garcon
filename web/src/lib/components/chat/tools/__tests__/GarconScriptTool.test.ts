import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import GarconScriptResultRow from '../../transcript/rows/GarconScriptResultRow.svelte';
import GarconScriptResultSummary from '../../transcript/rows/GarconScriptResultSummary.svelte';

const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const OTHER_VIEW = '99999999-222b-49d2-ac39-1c91f9fb1174';
const content = {
  type: 'garcon-script-result' as const,
  requestViewId: VIEW,
  requestOrdinal: 4,
  status: 'error' as const,
  returnKind: 'silent' as const,
  effectCount: 1,
  code: 'SYNTAX',
  line: 2,
  denialCause: 'rule' as const,
  executorId: 'remote-1',
};

describe('GarconScriptResultRow', () => {
  it('offers Load request for an orphan result and reports true source unavailability', async () => {
    const onLoadRequest = vi.fn().mockResolvedValue('unavailable');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    const button = screen.getByRole('button', { name: 'Load request' });
    await fireEvent.click(button);
    expect(onLoadRequest).toHaveBeenCalledOnce();
    await waitFor(() => expect(screen.getByText('Script source unavailable')).toBeTruthy());
    expect(screen.queryByText('Request is more than five pages back.')).toBeNull();
    expect(screen.getByText('Script failed')).toBeTruthy();
    expect(screen.getByText('A script permission rule denied this operation.')).toBeTruthy();
  });

  it('shows source unavailable without Load request when the rendered view differs from the request view', () => {
    const onLoadRequest = vi.fn().mockResolvedValue('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: OTHER_VIEW, onLoadRequest });
    expect(screen.getByText('Script source unavailable')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Load request' })).toBeNull();
    expect(onLoadRequest).not.toHaveBeenCalled();
  });

  it('shows source unavailable without Load request when the rendered view is unknown', () => {
    const onLoadRequest = vi.fn().mockResolvedValue('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: null, onLoadRequest });
    expect(screen.getByText('Script source unavailable')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Load request' })).toBeNull();
    expect(onLoadRequest).not.toHaveBeenCalled();
  });

  it('shows the five-page cap notice without claiming source unavailability', async () => {
    const onLoadRequest = vi.fn().mockResolvedValue('cap-reached');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() =>
      expect(screen.getByText('Request is more than five pages back.')).toBeTruthy());
    expect(screen.queryByText('Script source unavailable')).toBeNull();
  });

  it('merges the loaded request without showing an unavailable notice', async () => {
    const onLoadRequest = vi.fn().mockResolvedValue('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() => expect(onLoadRequest).toHaveBeenCalledOnce());
    expect(screen.queryByText('Script source unavailable')).toBeNull();
  });

  it.each(['cancelled', 'view-changed', 'failed'] as const)(
    'keeps Load request retryable without unavailability on %s',
    async (status) => {
      const onLoadRequest = vi.fn()
        .mockResolvedValueOnce(status)
        .mockResolvedValueOnce('loaded');
      render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
      await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
      await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(1));
      await waitFor(() =>
        expect(screen.getByRole('button', { name: 'Load request' }).hasAttribute('disabled')).toBe(false));
      expect(screen.queryByText('Script source unavailable')).toBeNull();
      expect(screen.queryByText('Request is more than five pages back.')).toBeNull();
      await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
      await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(2));
      expect(screen.queryByText('Script source unavailable')).toBeNull();
    },
  );

  it('keeps Load request retryable after an unexpected load rejection', async () => {
    const onLoadRequest = vi.fn()
      .mockRejectedValueOnce(new Error('Synthetic load failure'))
      .mockResolvedValueOnce('loaded');
    render(GarconScriptResultRow, { content, renderedViewId: VIEW, onLoadRequest });
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Load request' }).hasAttribute('disabled')).toBe(false));
    expect(screen.queryByText('Script source unavailable')).toBeNull();
    await fireEvent.click(screen.getByRole('button', { name: 'Load request' }));
    await waitFor(() => expect(onLoadRequest).toHaveBeenCalledTimes(2));
  });

  it.each([
    ['workspace-disabled', 'Scripts are disabled for this workspace.'],
    ['executor-limit', 'The originating executor does not allow workspace reads.'],
    ['turn-profile', "The turn's script profile does not permit this operation."],
    ['rule', 'A script permission rule denied this operation.'],
  ] as const)('renders the %s denial cause in plain language', (denialCause, text) => {
    render(GarconScriptResultSummary, { content: { ...content, denialCause } });
    expect(screen.getByText(text)).toBeTruthy();
  });

  it.each([
    ['workspace-disabled', 'Turn on agent commands and allow garcon-script in Settings > Permissions under Script permissions.'],
    ['turn-profile', 'Unattended and emit-only turns cannot use this operation. Run it from an interactive chat turn.'],
    ['rule', "This chat's Script permissions do not allow this operation."],
  ] as const)('explains the %s denial without private navigation', (denialCause, guidance) => {
    const { container } = render(GarconScriptResultSummary, { content: { ...content, denialCause } });
    const element = container.querySelector(`[data-script-denial-guidance="${denialCause}"]`);
    expect(element?.textContent).toBe(guidance);
    expect(container.querySelector('[data-script-denial-action]')).toBeNull();
  });

  it('leaves executor denial navigation absent without private context', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: { ...content, denialCause: 'executor-limit' },
    });
    expect(container.querySelector('[data-script-denial-guidance]')).toBeNull();
    expect(container.querySelector('[data-script-denial-action]')).toBeNull();
  });

  it('renders historical success with neutral wording instead of a live return kind', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: {
        type: 'garcon-script-result',
        requestViewId: VIEW,
        requestOrdinal: 4,
        status: 'ok',
        returnKind: 'historical',
        effectCount: 0,
      },
    });
    expect(container.querySelector('[data-script-result-status]')?.textContent).toBe('Completed');
    expect(container.textContent).not.toContain('Returned none');
    expect(container.textContent).not.toContain('Ran silently');
  });

  it('includes a zero effect count for errors', () => {
    const { container } = render(GarconScriptResultSummary, {
      content: {
        type: 'garcon-script-result',
        requestViewId: VIEW,
        requestOrdinal: 4,
        status: 'error',
        returnKind: 'silent',
        effectCount: 0,
      },
    });
    expect(container.querySelector('[data-script-effects]')?.textContent).toBe('Recorded effects: 0');
  });
});
