export const SERVER_RUNTIME_FILENAME = 'runtime.json';
const SERVER_RUNTIME_PROOF_CONTEXT = 'garcon-runtime-proof-v1';

export function runtimeProofPayload(instanceId: string, challenge: string): string {
  return `${SERVER_RUNTIME_PROOF_CONTEXT}\0${instanceId}\0${challenge}`;
}
