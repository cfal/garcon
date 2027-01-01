export function checkWebmLength(bytes: Buffer): void {
  const segment = bytes.indexOf(Buffer.from('18538067', 'hex'));
  const size = segment + 4;
  if (bytes.includes(Buffer.alloc(4096)) || segment < 0 || bytes[size] !== 1 || bytes.length < size + 8
    || bytes.readBigUInt64BE(size) !== (1n << 56n) + BigInt(bytes.length - size - 8)) {
    throw new Error('Missing or incomplete Playwright WebM segment');
  }
}
