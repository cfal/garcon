import { createCipheriv, createDecipheriv, createPublicKey, generateKeyPairSync, privateDecrypt, publicEncrypt, randomBytes, type KeyObject } from 'node:crypto';
import { existsSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';

export const artifacts = ['receipt.json', 'Garcon.ipa', 'Garcon.dSYM.zip', 'undefined-symbols.txt'];
export const segmentSize = 61000;

export function seal(pem: string, material: object) {
  const recipient = createPublicKey(pem);
  if (recipient.asymmetricKeyType !== 'rsa' || recipient.asymmetricKeyDetails?.modulusLength !== 3072) throw new Error('Invalid guest key');
  const key = randomBytes(32);
  const iv = randomBytes(12);
  const cipher = createCipheriv('aes-256-gcm', key, iv);
  const wrapped = publicEncrypt({ key: recipient, oaepHash: 'sha256' }, key);
  const body = Buffer.concat([cipher.update(JSON.stringify(material)), cipher.final()]);
  return JSON.stringify([wrapped, iv, cipher.getAuthTag(), body].map(value => value.toString('base64')));
}

export function unseal(privateKey: KeyObject, envelope: string) {
  const [wrapped, iv, tag, body] = JSON.parse(envelope).map((part: string) => Buffer.from(part, 'base64'));
  const key = privateDecrypt({ key: privateKey, oaepHash: 'sha256' }, wrapped);
  const decipher = createDecipheriv('aes-256-gcm', key, iv);
  decipher.setAuthTag(tag);
  return Buffer.concat([decipher.update(body), decipher.final()]);
}

async function signingInput() {
  try {
    const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 3072 });
    writeFileSync('../signing.pub.tmp', publicKey.export({ type: 'spki', format: 'pem' }), { flag: 'wx' });
    renameSync('../signing.pub.tmp', '../signing.pub');
    for (let i = 0; i < 180 && !existsSync('../sealed'); i++) await Bun.sleep(1000);
    return unseal(privateKey, readFileSync('../sealed', 'utf8'));
  } finally {
    for (const path of ['../signing.pub', '../signing.pub.tmp', '../sealed']) rmSync(path, { force: true });
  }
}

async function archive() {
  const result = Bun.spawnSync(['/usr/bin/python3', '-I', '-B', 'native/scripts/ios-signing.py'], {
    stdin: await signingInput(), stdout: 'ignore', stderr: 'inherit',
  });
  if (result.exitCode !== 0) throw new Error('Signing failed');
  const counts = artifacts.map(name => {
    const text = readFileSync('native/artifacts/ios-release/' + name).toString('base64');
    for (let i = 0; i * segmentSize < text.length; i++) {
      writeFileSync('../' + name + '.' + i, text.slice(i * segmentSize, (i + 1) * segmentSize), { flag: 'wx' });
    }
    return Math.ceil(text.length / segmentSize);
  });
  console.log(JSON.stringify(counts));
}

if (import.meta.main) archive().catch(() => {
  console.error('Failed: SIGNED_ARCHIVE');
  process.exit(1);
});
