import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { getAuthService } from '../../../../legacy/server/controller/auth/service.ts';
import { authenticateHttpRequest } from '../../../../legacy/server/controller/lib/http-request.ts';
import authRoutes from '../../../../legacy/server/controller/routes/auth.ts';

const root = await mkdtemp(join(tmpdir(), 'garcon-auth-credential-order-'));
try {
  process.env.GARCON_CONFIG_DIR = root;
  process.env.GARCON_AUTH_DISABLED = 'false';
  const { token } = await getAuthService().register({ username: 'owner-before', password: 'password-before' });
  const { principal } = await authenticateHttpRequest(new Request('http://localhost/api/v1/auth/user', {
    headers: { Authorization: `Bearer ${token}` },
  }));
  if (principal?.mode !== 'authenticated') throw new Error('Fixture authentication failed');

  const change = (operation: 'username' | 'password', body?: string) => {
    const url = new URL(`http://localhost/api/v1/auth/${operation}`);
    const request = new Request(url, { method: 'PATCH', headers: { 'Content-Type': 'application/json' }, body });
    return authRoutes[url.pathname].PATCH(request, url, null, { principal });
  };

  const replies = await Promise.all([
    change('username'),
    change('password', JSON.stringify({ currentPassword: 'password-before', newPassword: 'password-after' })),
  ]);
  console.log(JSON.stringify(await Promise.all(replies.map(async reply => [reply.status, await reply.json()]))));
} finally {
  await rm(root, { recursive: true, force: true });
}
