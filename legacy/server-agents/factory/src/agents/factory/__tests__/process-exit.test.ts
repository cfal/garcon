import { processExitConformance } from '../../../../../common/src/lifecycle/__tests__/process-exit-conformance.js';
import { publicCliLifecycle } from '../../../../../common/src/lifecycle/__tests__/public-cli-lifecycle.js';
import { FactoryCliRuntime } from '../factory-cli.js';

processExitConformance(() => new FactoryCliRuntime({ terminationTimings: { termMs: 20, killMs: 20 } }));
publicCliLifecycle(
  new URL('../../../../../../../crates/garcon-agent-factory/tests/fixtures/droid.ts', import.meta.url),
  'peer',
  (binary, root) => new FactoryCliRuntime({ config: {
    binary: () => binary,
    apiKey: () => null,
    homeOverride: () => root,
  } }),
  'FACTORY_HOME_OVERRIDE',
);
