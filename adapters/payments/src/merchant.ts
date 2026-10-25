import { createPaymentWrapper, type PaymentWrappedHandler, type PaymentWrapperConfig } from '@x402/mcp';
import type { x402ResourceServer } from '@x402/core/server';
import type { PaymentRequirements } from '@x402/core/types';
import { retailPrice } from './pricing.ts';

/** Retail transport only. Identity, durable accounting, and upstream access stay with Hearth. */
export function createRetailMcpTool<T extends Record<string, unknown>>(
  server: x402ResourceServer,
  config: {
    offer: PaymentRequirements;
    wholesale: string;
    markupBasisPoints: number;
    resource: NonNullable<PaymentWrapperConfig['resource']>;
    authorize: (args: T, extra: unknown) => Promise<void>;
    hooks: NonNullable<PaymentWrapperConfig['hooks']>;
  },
  execute: PaymentWrappedHandler<T>,
) {
  const offer = structuredClone(config.offer);
  offer.amount = retailPrice(config.wholesale, config.markupBasisPoints);
  const wrapped = createPaymentWrapper(server, { accepts: [offer], resource: structuredClone(config.resource), hooks: config.hooks })(execute);
  return async (args: T, extra: unknown) => {
    // Identity and commerce admission precede any SDK verification/settlement effect.
    await config.authorize(args, extra);
    return wrapped(args, extra);
  };
}
