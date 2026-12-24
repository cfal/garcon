import type { Locator, Page } from 'playwright';
import type { GarconTestClient } from './garcon-client.js';

export async function dismissNewChatLanding(page: Page): Promise<void> {
  const landing = page.getByRole('dialog', { name: 'New Chat', exact: true });
  await landing.getByRole('button', { name: 'Close', exact: true }).click();
  await landing.waitFor({ state: 'detached' });
}

export async function chooseNewChatProject(landing: Locator, projectPath: string): Promise<void> {
  await landing.getByRole('button', { name: 'Choose folder', exact: true }).click();
  const path = landing.getByRole('textbox', { name: 'Project Path', exact: true });
  await path.fill(projectPath);
  await path.press('Enter');
}

export async function saveNewChatProject(
  client: GarconTestClient,
  projectPath: string,
  executorId = client.executorId,
): Promise<void> {
  const paths = executorId === 'local'
    ? { pinnedProjectPaths: [projectPath], recentProjectPaths: [projectPath] }
    : { byExecutor: { [executorId]: { pinnedPaths: [projectPath] } } };
  await client.put('/api/v1/app/settings', { paths });
}
