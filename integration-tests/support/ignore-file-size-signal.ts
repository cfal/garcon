import { dlopen, FFIType } from 'bun:ffi';

// Bun resets the inherited SIGXFSZ disposition before evaluating the entrypoint.
const libc = dlopen('libc.so.6', {
  sigignore: { args: [FFIType.i32], returns: FFIType.i32 },
});
try {
  if (libc.symbols.sigignore(25) !== 0) throw new Error('Could not ignore SIGXFSZ');
} finally {
  libc.close();
}
