import { createJsonChannelStore } from 'mppx/client';

export interface ChannelKv {
  get(key: string): Promise<string | undefined>;
  set(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

/** The caller provides durable storage and serializes funding across processes. */
export function paymentSessionStore(scope: { payer: string; signer: string }, kv: ChannelKv) {
  const prefix = JSON.stringify([scope.payer, scope.signer]);
  return createJsonChannelStore({
    get: key => kv.get(`${prefix}:${key}`),
    set: (key, value) => kv.set(`${prefix}:${key}`, value),
    delete: key => kv.delete(`${prefix}:${key}`),
  });
}
