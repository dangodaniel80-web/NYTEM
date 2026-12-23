import assert from 'node:assert/strict';
import { test } from 'node:test';
import { format, percentOf, sum } from '../src/money.js';

test('cents are shown as dollars', () => {
  assert.equal(format(5), '$0.05');
  assert.equal(format(123456), '$1234.56');
  assert.equal(format(-250), '-$2.50');
});

test('a percentage is rounded to whole cents', () => {
  assert.equal(percentOf(199, 10), 20);
  assert.equal(percentOf(0, 10), 0);
});

test('amounts are added up', () => {
  assert.equal(sum([]), 0);
  assert.equal(sum([100, 250]), 350);
});
