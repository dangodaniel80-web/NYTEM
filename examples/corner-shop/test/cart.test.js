import assert from 'node:assert/strict';
import { beforeEach, describe, it } from 'node:test';
import { Cart } from '../src/cart.js';
import { Catalog } from '../src/catalog.js';

describe('cart', () => {
  let cart;

  beforeEach(() => {
    const milk = { id: 'milk', name: 'Milk', price: 119, stock: 5 };
    const bread = { id: 'bread', name: 'Bread', price: 389, stock: 1 };
    cart = new Cart(new Catalog([milk, bread]));
  });

  it('adds up the same product', () => {
    cart.add('milk').add('milk', 2);
    const [line] = cart.lines();
    assert.equal(line.quantity, 3);
    assert.equal(line.total, 357);
  });

  it('does not sell more than there is', () => {
    cart.add('bread');
    assert.throws(() => cart.add('bread'), /Only 1 of Bread left/);
    assert.equal(cart.lines()[0].quantity, 1);
  });

  it('refuses strange quantities', () => {
    for (const quantity of [0, -1, 1.5, 21, 'two']) {
      assert.throws(() => cart.add('milk', quantity), { status: 400 });
    }
  });

  it('takes a product out', () => {
    cart.add('milk').add('bread');
    cart.set('milk', 0);
    cart.remove('bread');
    assert.ok(cart.isEmpty());
  });
});
