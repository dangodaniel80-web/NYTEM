import { ShopError } from './errors.js';

// Keeps count of what is on the shelf.
export class Inventory {
  constructor(catalog) {
    this.catalog = catalog;
  }

  inStock(id) {
    return this.catalog.get(id).stock;
  }

  // Takes all lines off the shelf, or none of them.
  take(lines) {
    for (const { id, quantity } of lines) {
      const product = this.catalog.get(id);
      if (product.stock < quantity) {
        throw new ShopError(`Only ${product.stock} of ${product.name} left.`, 409);
      }
    }
    for (const { id, quantity } of lines) this.catalog.get(id).stock -= quantity;
  }

  putBack(lines) {
    for (const { id, quantity } of lines) this.catalog.get(id).stock += quantity;
  }

  runningLow(limit = 10) {
    return this.catalog
      .all()
      .filter((product) => product.stock <= limit)
      .sort((a, b) => a.stock - b.stock);
  }
}
