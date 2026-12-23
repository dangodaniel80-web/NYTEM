import { ShopError } from './errors.js';
import { wholeNumber } from './validate.js';

const MOST_OF_ONE = 20;

export class Cart {
  constructor(catalog) {
    this.catalog = catalog;
    this.quantities = new Map();
    this.coupon = null;
  }

  add(id, quantity = 1) {
    wholeNumber(quantity, 'Quantity', { min: 1, max: MOST_OF_ONE });
    return this.set(id, (this.quantities.get(id) ?? 0) + quantity);
  }

  set(id, quantity) {
    const product = this.catalog.get(id);
    wholeNumber(quantity, 'Quantity', { min: 0, max: MOST_OF_ONE });
    if (quantity > product.stock) {
      throw new ShopError(`Only ${product.stock} of ${product.name} left.`, 409);
    }
    if (quantity === 0) this.quantities.delete(id);
    else this.quantities.set(id, quantity);
    return this;
  }

  remove(id) {
    this.quantities.delete(id);
    return this;
  }

  clear() {
    this.quantities.clear();
    this.coupon = null;
  }

  isEmpty() {
    return this.quantities.size === 0;
  }

  lines() {
    return [...this.quantities].map(([id, quantity]) => {
      const { name, picture, price } = this.catalog.get(id);
      return { id, name, picture, price, quantity, total: price * quantity };
    });
  }
}
