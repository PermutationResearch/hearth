// The opening marker supplies the delimiter and minimum closing length.
const CLOSING_FENCE = /^ {0,3}(`{3,}|~{3,})\s*$/;

export function closesFence(line: string, opening: string): boolean {
  const close = CLOSING_FENCE.exec(line)?.[1];
  return close !== undefined && close[0] === opening[0] && close.length >= opening.length;
}
