import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { Coupons } from '../src/coupons.js';
import { priceOf, SHIPPING } from '../src/pricing.js';

const goods = (total) => [{ total }];

describe('price', () => {
  it('adds shipping and tax', () => {
    const price = priceOf(goods(1000));
    assert.equal(price.shipping, SHIPPING);
    assert.equal(price.tax, 80);
    assert.equal(price.total, 1575);
    assert.equal(price.untilFreeShipping, 3000);
  });

  it('is nothing for an empty cart', () => {
    assert.equal(priceOf([]).total, 0);
  });

  it('has free shipping from $40.00', () => {
    assert.equal(priceOf(goods(3999)).shipping, SHIPPING);
    assert.equal(priceOf(goods(4000)).shipping, 0);
    assert.equal(priceOf(goods(4001)).shipping, 0);
  });
});

describe('coupons', () => {
  const coupons = new Coupons(
    [
      { code: 'TEN', kind: 'percent', value: 10, minimum: 0 },
      { code: 'FIVER', kind: 'amount', value: 500, minimum: 1000 },
      { code: 'FREESHIP', kind: 'shipping', value: 0, minimum: 0 },
      { code: 'OLD', kind: 'percent', value: 50, minimum: 0, ends: '2024-08-31' },
    ],
    () => new Date('2026-01-01'),
  );

  it('takes a percentage off before tax', () => {
    const price = priceOf(goods(1000), coupons.check(' ten ', 1000));
    assert.equal(price.discount, 100);
    assert.equal(price.tax, 72);
  });

  it('takes an amount off', () => {
    assert.equal(priceOf(goods(1200), coupons.check('FIVER', 1200)).discount, 500);
    assert.throws(() => coupons.check('FIVER', 999), /at least \$10\.00/);
  });

  it('can make shipping free', () => {
    assert.equal(priceOf(goods(100), coupons.check('FREESHIP', 100)).shipping, 0);
  });

  it('refuses unknown and old codes', () => {
    assert.throws(() => coupons.check('NOPE', 100), { status: 404 });
    assert.throws(() => coupons.check('OLD', 100), /has ended/);
  });
});
