import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Catalog } from '../src/catalog.js';
import { Reviews } from '../src/reviews.js';

const shop = () => new Reviews(new Catalog([{ id: 'milk', name: 'Milk', price: 119, stock: 5 }]));

test('the rating is the average of the stars', () => {
  const reviews = shop();
  assert.equal(reviews.rating('milk'), null);
  for (const stars of [5, 4, 4]) reviews.add('milk', { stars, author: 'Sam', comment: 'Good' });
  assert.equal(reviews.rating('milk'), 4.3);
});

test('the newest review comes first', () => {
  const reviews = shop();
  reviews.add('milk', { stars: 5, author: 'Sam', comment: 'First' });
  reviews.add('milk', { stars: 1, author: 'Alex', comment: 'Second' });
  assert.equal(reviews.for('milk')[0].comment, 'Second');
});

test('a review needs one to five stars and a comment', () => {
  const reviews = shop();
  assert.throws(() => reviews.add('milk', { stars: 6, author: 'Sam', comment: 'Wow' }));
  assert.throws(() => reviews.add('milk', { stars: 5, author: 'Sam', comment: ' ' }));
  assert.throws(() => reviews.add('gold', { stars: 5, author: 'Sam', comment: 'Wow' }));
});
