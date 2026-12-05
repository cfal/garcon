import { dlopen, FFIType } from 'bun:ffi';

// Bun resets dispositions during startup and re-raises a signal without a listener.
process.on('SIGUSR2', () => {
  const libc = dlopen('libc.so.6', {
    sigignore: { args: [FFIType.i32], returns: FFIType.i32 },
  });
  try {
    if (libc.symbols.sigignore(25) !== 0) throw new Error('Could not ignore SIGXFSZ');
    console.log('Fixture armed SIGXFSZ ignore');
  } finally {
    libc.close();
  }
});
