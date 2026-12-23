import { ShopError } from './errors.js';
import { format, percentOf } from './money.js';

export class Coupons {
  constructor(coupons, today = () => new Date()) {
    this.coupons = new Map(coupons.map((coupon) => [coupon.code, coupon]));
    this.today = today;
  }

  // Returns the coupon, or says why it cannot be used.
  check(code, subtotal) {
    const coupon = this.coupons.get(String(code).trim().toUpperCase());
    if (!coupon) throw new ShopError('That coupon does not exist.', 404);
    if (coupon.ends && this.today().toISOString().slice(0, 10) > coupon.ends) {
      throw new ShopError('That coupon has ended.');
    }
    if (subtotal < coupon.minimum) {
      throw new ShopError(`Spend at least ${format(coupon.minimum)} to use this coupon.`);
    }
    return coupon;
  }
}

// What a coupon takes off the goods. It is never more than they cost.
export function discountFor(coupon, subtotal) {
  if (!coupon) return 0;
  if (coupon.kind === 'percent') return percentOf(subtotal, coupon.value);
  if (coupon.kind === 'amount') return Math.min(coupon.value, subtotal);
  return 0;
}
