import { existsSync } from 'node:fs';

const release = process.env.GARCON_TEST_TRACE_SEARCH_RELEASE;
if (release) {
  let armed = false;
  globalThis.setTimeout = new Proxy(globalThis.setTimeout, {
    apply(original, receiver, parameters) {
      const [callback, delay, ...args] = parameters;
      if (armed || delay !== 250 || !/[\\/]search[\\/]transcript-search-service\.ts:/.test(new Error().stack ?? '')) {
        return Reflect.apply(original, receiver, parameters);
      }
      armed = true;
      // Keep the real startup callback pending until the authenticated socket can observe it.
      const timer = setInterval(() => {
        if (!existsSync(release)) return;
        clearInterval(timer);
        Reflect.apply(callback, timer, args);
      }, 5);
      return timer;
    },
  });
}
