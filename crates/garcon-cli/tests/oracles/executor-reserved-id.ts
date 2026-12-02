import { discoverRuntime } from '../../../../cli/discovery.ts';
import { GarconClient } from '../../../../cli/garcon-client.ts';

const [configDir, id] = process.argv.slice(2);
const client = new GarconClient(await discoverRuntime({ configDir: configDir!, runtime: 'controller' }));
await client.updateExecutor(id!, { label: 'Synthetic' });
await client.deleteExecutor(id!);
await client.getExecutorConnection(id!);
