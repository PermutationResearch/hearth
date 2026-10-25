import { atomic } from './purchase.ts';

/** Cost-plus retail amount, rounded up once in the asset's atomic units. */
export function retailPrice(wholesale: string, markupBasisPoints: number): string {
  if (!Number.isSafeInteger(markupBasisPoints) || markupBasisPoints < 0) throw new Error('markup must be nonnegative integer basis points');
  return ((atomic(wholesale) * (10_000n + BigInt(markupBasisPoints)) + 9_999n) / 10_000n).toString();
}
