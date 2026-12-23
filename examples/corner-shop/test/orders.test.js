import assert from 'node:assert/strict';
import { beforeEach, describe, it } from 'node:test';
import { Cart } from '../src/cart.js';
import { Catalog } from '../src/catalog.js';
import { Inventory } from '../src/inventory.js';
import { Orders } from '../src/orders.js';

const customer = { name: 'Sam Example', email: 'Sam@Example.com', address: '1 High Street' };

describe('orders', () => {
  let catalog;
  let inventory;
  let orders;
  let cart;

  beforeEach(() => {
    catalog = new Catalog([{ id: 'milk', name: 'Milk', price: 119, stock: 5 }]);
    inventory = new Inventory(catalog);
    orders = new Orders({ inventory, now: () => new Date('2026-01-02T10:00:00Z') });
    cart = new Cart(catalog);
  });

  it('takes the products off the shelf and empties the cart', () => {
    const order = orders.place(cart.add('milk', 2), customer);
    assert.equal(order.number, 1001);
    assert.equal(order.customer.email, 'sam@example.com');
    assert.equal(inventory.inStock('milk'), 3);
    assert.ok(cart.isEmpty());
  });

  it('needs products and an address', () => {
    assert.throws(() => orders.place(cart, customer), /cart is empty/);
    cart.add('milk');
    assert.throws(() => orders.place(cart, { ...customer, email: 'sam' }), /email/);
    assert.throws(() => orders.place(cart, { ...customer, address: '' }), /Address/);
    assert.equal(inventory.inStock('milk'), 5);
  });

  it('goes through its steps in order', () => {
    const { number } = orders.place(cart.add('milk'), customer);
    assert.throws(() => orders.move(number, 'delivered'), { status: 409 });
    for (const status of ['packed', 'sent', 'delivered']) orders.move(number, status);
    assert.equal(orders.get(number).history.length, 4);
    assert.throws(() => orders.cancel(number), { status: 409 });
  });

  it('puts the products back when it is cancelled', () => {
    const { number } = orders.place(cart.add('milk', 2), customer);
    orders.cancel(number);
    assert.equal(inventory.inStock('milk'), 5);
    assert.equal(orders.sales().length, 0);
  });
});
