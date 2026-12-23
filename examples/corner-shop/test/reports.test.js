import assert from 'node:assert/strict';
import { test } from 'node:test';
import { toCsv } from '../src/csv.js';
import { bestSellers, salesByDay, salesCsv, summary } from '../src/reports.js';

const order = (day, total, ...lines) => ({
  placedAt: `${day}T10:00:00.000Z`,
  price: { total },
  lines: lines.map(([id, quantity]) => ({ id, name: id, quantity, total: quantity * 100 })),
});
const orders = {
  sales: () => [
    order('2026-01-02', 500, ['milk', 2], ['bread', 1]),
    order('2026-01-01', 300, ['bread', 3]),
    order('2026-01-02', 101, ['milk', 1]),
  ],
};

test('best sellers come first', () => {
  const [first, second] = bestSellers(orders);
  assert.deepEqual([first.id, first.quantity, first.total], ['bread', 4, 400]);
  assert.equal(second.id, 'milk');
});

test('sales are added up for each day', () => {
  assert.deepEqual(salesByDay(orders), [
    { day: '2026-01-01', orders: 1, total: 300 },
    { day: '2026-01-02', orders: 2, total: 601 },
  ]);
  assert.match(salesCsv(orders), /^day,orders,total\n2026-01-01,1,300\n/);
});

test('the summary has an average', () => {
  const report = summary(orders, { runningLow: () => [] });
  assert.equal(report.total, 901);
  assert.equal(report.average, 300);
});

test('difficult values are quoted in a CSV file', () => {
  assert.equal(toCsv(['a'], [{ a: 'x,"y"' }]), 'a\n"x,""y"""\n');
});
