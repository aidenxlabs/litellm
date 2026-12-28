import { describe, expect, it } from 'vitest';

import { add, compare, divide, money, share, subtract, wholeMoney } from './decimal';

describe('decimal', () => {
  it('adds and subtracts without a rounding error', () => {
    expect(add('0.1', '0.2')).toBe('0.3');
    expect(add('1e-7', '0')).toBe('0.0000001');
    expect(add('1.50', '-1.5')).toBe('0');
    expect(add('12E+2', '0.05')).toBe('1200.05');
    expect(subtract('500', '462.10')).toBe('37.9');
    expect(subtract('0.1', '0.3')).toBe('-0.2');
    // More digits than a number holds.
    expect(add('9007199254740993.000000000000000001', '1')).toBe('9007199254740994.000000000000000001');
  });

  it('compares by value, not by text', () => {
    expect(compare('10', '9.99')).toBe(1);
    expect(compare('-1', '0.5')).toBe(-1);
    expect(compare('1.0', '1')).toBe(0);
    expect(compare('0', '-0.00')).toBe(0);
  });

  it('writes money with two decimals, rounded half away from zero', () => {
    expect(money('1234.005')).toBe('$1,234.01');
    expect(money('-0.004')).toBe('$0.00');
    expect(money('-1234567.895')).toBe('-$1,234,567.90');
    expect(money('0')).toBe('$0.00');
    expect(money('999.995')).toBe('$1,000.00');
    expect(money('1e3')).toBe('$1,000.00');
  });

  it('divides to six digits, a half away from zero', () => {
    expect(divide('10', '4')).toBe('2.5');
    expect(divide('2', '3')).toBe('0.666667');
    expect(divide('-2', '3')).toBe('-0.666667');
    expect(divide('3', '1500e-3')).toBe('2');
    expect(divide('0', '7')).toBe('0');
  });

  it('writes a share of a whole as a percentage', () => {
    expect(share('0', '0')).toBe('—');
    expect(share('5', '0')).toBe('—');
    expect(share('42.4', '100')).toBe('42%');
    expect(share('1', '3')).toBe('33%');
    expect(share('2', '3')).toBe('67%');
    expect(share('1200', '1000')).toBe('120%');
    expect(share('0', '7')).toBe('0%');
  });

  it('refuses what is no decimal', () => {
    for (const text of ['', 'abc', '1,000', '1.2.3', 'NaN']) expect(() => add(text, '0')).toThrow(RangeError);
  });
});

describe('wholeMoney', () => {
  it('drops nothing of an amount under a cent', () => {
    expect(wholeMoney('0.000300000000')).toBe('$0.0003');
    expect(wholeMoney('1234.00125')).toBe('$1,234.00125');
    expect(wholeMoney('12.5')).toBe('$12.50');
    expect(wholeMoney('0')).toBe('$0.00');
    expect(wholeMoney('0.010000')).toBe('$0.01');
  });
});
