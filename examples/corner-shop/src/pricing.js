import { discountFor } from './coupons.js';
import { percentOf, sum } from './money.js';

export const SHIPPING = 495;
export const FREE_SHIPPING_FROM = 4000;
export const TAX_PERCENT = 8;

// Adds everything up: goods, minus the coupon, plus shipping, plus tax on the goods.
export function priceOf(lines, coupon = null) {
  const subtotal = sum(lines.map((line) => line.total));
  const discount = discountFor(coupon, subtotal);
  const goods = subtotal - discount;
  const free = coupon?.kind === 'shipping' || goods > FREE_SHIPPING_FROM;
  const shipping = lines.length === 0 || free ? 0 : SHIPPING;
  const tax = percentOf(goods, TAX_PERCENT);
  return {
    subtotal,
    discount,
    shipping,
    tax,
    total: goods + shipping + tax,
    untilFreeShipping: shipping === 0 ? 0 : FREE_SHIPPING_FROM - goods,
  };
}
