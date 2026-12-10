import { ProtocolError } from 'puppeteer-core';

export async function performLightpandaAction(
  action: () => Promise<unknown>,
  confirm: () => Promise<unknown>,
): Promise<void> {
  try {
    await action();
  } catch (error) {
    if (!(error instanceof ProtocolError) || error.originalMessage !== 'Promise was collected') throw error;
  }
  await confirm();
}
