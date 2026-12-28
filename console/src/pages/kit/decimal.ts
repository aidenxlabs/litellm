/** Amounts are decimals in text, as the gateway writes them, and are never made numbers: they are added up
 * to the last digit and only rounded to be read. */
interface Decimal {
  /** The value without its point. */
  digits: bigint;
  /** How many of the digits are behind the point. */
  scale: number;
}

const DECIMAL = /^([+-]?)(\d+)(?:\.(\d*))?(?:e([+-]?\d+))?$/i;

function parse(text: string): Decimal {
  const [, sign, whole, fraction = '', exponent = '0'] = DECIMAL.exec(text.trim()) ?? [];
  if (whole === undefined) throw new RangeError(`not a decimal: ${text}`);
  const digits = BigInt(`${whole}${fraction}`) * (sign === '-' ? -1n : 1n);
  const scale = fraction.length - Number(exponent);
  return scale < 0 ? { digits: digits * 10n ** BigInt(-scale), scale: 0 } : { digits, scale };
}

/** The digits of both at the larger scale of the two. */
function aligned(a: string, b: string): { left: bigint; right: bigint; scale: number } {
  const [one, other] = [parse(a), parse(b)];
  const scale = Math.max(one.scale, other.scale);
  const at = (of: Decimal) => of.digits * 10n ** BigInt(scale - of.scale);
  return { left: at(one), right: at(other), scale };
}

const magnitude = (value: bigint): bigint => (value < 0n ? -value : value);

/** The digits before the point and the `scale` digits behind it, without a sign. */
function split(digits: bigint, scale: number): { whole: string; fraction: string } {
  const text = magnitude(digits)
    .toString()
    .padStart(scale + 1, '0');
  return { whole: text.slice(0, text.length - scale), fraction: text.slice(text.length - scale) };
}

function write(digits: bigint, scale: number): string {
  const { whole, fraction } = split(digits, scale);
  const kept = fraction.replace(/0+$/, '');
  return `${digits < 0n ? '-' : ''}${whole}${kept === '' ? '' : `.${kept}`}`;
}

/** `value / by`, rounded to a whole, a half away from zero. */
function divided(value: bigint, by: bigint): bigint {
  const size = (2n * magnitude(value) + magnitude(by)) / (2n * magnitude(by));
  return value < 0n === by < 0n ? size : -size;
}

export function add(a: string, b: string): string {
  const { left, right, scale } = aligned(a, b);
  return write(left + right, scale);
}

export function subtract(a: string, b: string): string {
  const { left, right, scale } = aligned(a, b);
  return write(left - right, scale);
}

/** How many digits behind the point a quotient has at most. */
const QUOTIENT_DIGITS = 6;

/** `value / by`, rounded to six digits behind the point; `by` is not zero. */
export function divide(value: string, by: string): string {
  const { left, right } = aligned(value, by);
  return write(divided(left * 10n ** BigInt(QUOTIENT_DIGITS), right), QUOTIENT_DIGITS);
}

export function compare(a: string, b: string): -1 | 0 | 1 {
  const { left, right } = aligned(a, b);
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

/** `value` as an amount to read: to the cent, with a separator at the thousands. */
export function money(value: string): string {
  const { digits, scale } = parse(value);
  const cents = divided(digits * 100n, 10n ** BigInt(scale));
  const { whole, fraction } = split(cents, 2);
  return `${cents < 0n ? '-' : ''}$${whole.replace(/\B(?=(\d{3})+$)/g, ',')}.${fraction}`;
}

/** `value` as an amount to read, to its last digit: what one request costs can be less than a cent. */
export function wholeMoney(value: string): string {
  const [whole = '', fraction = ''] = value.split('.');
  const kept = fraction.replace(/0+$/, '');
  return kept.length <= 2 ? money(value) : `${money(whole).slice(0, -2)}${kept}`;
}

/** How much of `whole` is `part`, in whole per cent; of nothing there is no share. */
export function share(part: string, whole: string): string {
  const { left, right } = aligned(part, whole);
  return right === 0n ? '—' : `${divided(left * 100n, right).toString()}%`;
}
