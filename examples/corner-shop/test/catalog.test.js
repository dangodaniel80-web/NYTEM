import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { Catalog } from '../src/catalog.js';

const products = [
  { id: 'milk', name: 'Milk', category: 'dairy', price: 119, stock: 5 },
  { id: 'butter', name: 'Butter', category: 'dairy', price: 265, stock: 5 },
  { id: 'carrots', name: 'Carrots', category: 'vegetables', price: 89, stock: 5 },
  { id: 'coffee', name: 'Coffee', category: 'cupboard', price: 1099, stock: 5 },
];
const ids = (found) => found.products.map((product) => product.id);

describe('catalog', () => {
  const catalog = new Catalog(products);

  it('finds a product by its id', () => {
    assert.equal(catalog.get('milk').name, 'Milk');
    assert.throws(() => catalog.get('gold'), { status: 404 });
  });

  it('searches in names and categories', () => {
    assert.deepEqual(ids(catalog.find({ query: 'DAIRY' })), ['butter', 'milk']);
    assert.deepEqual(ids(catalog.find({ query: 'dairy mil' })), ['milk']);
    assert.equal(catalog.find({ query: 'gold' }).total, 0);
  });

  it('shows one category', () => {
    assert.deepEqual(ids(catalog.find({ category: 'vegetables' })), ['carrots']);
  });

  it('sorts by price', () => {
    const low = ['carrots', 'milk', 'butter', 'coffee'];
    assert.deepEqual(ids(catalog.find({ sort: 'price-low' })), low);
    assert.deepEqual(ids(catalog.find({ sort: 'price-high' })), low.toReversed());
    assert.throws(() => catalog.find({ sort: 'colour' }), { status: 400 });
  });

  it('gives one page at a time', () => {
    const second = catalog.find({ page: 2, perPage: 3 });
    assert.deepEqual(ids(second), ['milk']);
    assert.equal(second.pages, 2);
    assert.equal(catalog.find({ page: 99, perPage: 3 }).page, 2);
  });

  it('counts the products in each category', () => {
    assert.deepEqual(catalog.categories()[0], { name: 'dairy', products: 2 });
  });
});
