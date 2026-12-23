import { toCsv } from './csv.js';
import { sum } from './money.js';

// How many of each product were sold, best first.
export function bestSellers(orders, limit = 5) {
  const sold = new Map();
  for (const order of orders.sales()) {
    for (const { id, name, quantity, total } of order.lines) {
      const known = sold.get(id) ?? { id, name, quantity: 0, total: 0 };
      sold.set(id, {
        ...known,
        quantity: known.quantity + quantity,
        total: known.total + total,
      });
    }
  }
  return [...sold.values()].sort((a, b) => b.quantity - a.quantity).slice(0, limit);
}

export function salesByDay(orders) {
  const days = new Map();
  for (const order of orders.sales()) {
    const day = order.placedAt.slice(0, 10);
    const known = days.get(day) ?? { day, orders: 0, total: 0 };
    days.set(day, { day, orders: known.orders + 1, total: known.total + order.price.total });
  }
  return [...days.values()].sort((a, b) => a.day.localeCompare(b.day));
}

export function summary(orders, inventory) {
  const sales = orders.sales();
  const total = sum(sales.map((order) => order.price.total));
  return {
    orders: sales.length,
    total,
    average: sales.length === 0 ? 0 : Math.round(total / sales.length),
    bestSellers: bestSellers(orders),
    runningLow: inventory.runningLow().map(({ id, name, stock }) => ({ id, name, stock })),
  };
}

export function salesCsv(orders) {
  return toCsv(['day', 'orders', 'total'], salesByDay(orders));
}
