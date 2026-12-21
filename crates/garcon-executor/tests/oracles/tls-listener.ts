const [, , url, certificate] = Bun.argv;
if (!url || !certificate) throw new Error('Missing TLS probe URL or certificate');

let untrusted = false;
try {
  await fetch(url);
} catch {
  untrusted = true;
}
if (!untrusted) throw new Error('Accepted an untrusted certificate');
const response = await fetch(url, { tls: { ca: await Bun.file(certificate).text() } });
if (response.status !== 400) {
  throw new Error(`Expected a refused WebSocket handshake, got ${response.status}`);
}
