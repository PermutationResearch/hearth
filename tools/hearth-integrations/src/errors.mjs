export class IntegrationError extends Error {
  constructor(code, message, details = {}) {
    super(message);
    this.name = 'IntegrationError';
    this.code = code;
    this.details = details;
  }
}
export function fail(code, message, details) {
  throw new IntegrationError(code, message, details);
}
export function diagnostic(error) {
  return { code: error.code ?? 'INTERNAL', message: String(error.message ?? error).slice(0, 2000), details: error.details ?? {} };
}
export function cancelled(signal) {
  if (signal?.aborted) fail('CANCELLED', 'Operation cancelled', { possiblyDispatched: false });
}
