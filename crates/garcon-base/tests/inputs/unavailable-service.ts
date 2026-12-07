// Exercises the historical error encoding in the replay harness.
export function unavailableService(service: string): Error {
  return Object.assign(new Error(`Executor ${service} service is unavailable`), {
    name: 'AgentCallError',
    code: 'OPERATION_UNSUPPORTED',
    retryable: false,
    details: undefined,
    outcome: 'not-dispatched',
  });
}
