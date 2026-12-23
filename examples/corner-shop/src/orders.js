import { notFound, ShopError } from './errors.js';
import { priceOf } from './pricing.js';
import { email, text } from './validate.js';

// Which step can follow which.
const NEXT = {
  placed: ['packed', 'cancelled'],
  packed: ['sent', 'cancelled'],
  sent: ['delivered'],
  delivered: [],
  cancelled: [],
};

export class Orders {
  constructor({ inventory, now = () => new Date() }) {
    this.inventory = inventory;
    this.now = now;
    this.orders = [];
  }

  place(cart, customer) {
    if (cart.isEmpty()) throw new ShopError('Your cart is empty.');
    const details = {
      name: text(customer?.name, 'Name'),
      email: email(customer?.email),
      address: text(customer?.address, 'Address', { min: 5 }),
    };
    const lines = cart.lines();
    this.inventory.take(lines);
    const order = {
      number: 1001 + this.orders.length,
      status: 'placed',
      customer: details,
      lines,
      coupon: cart.coupon?.code ?? null,
      price: priceOf(lines, cart.coupon),
      placedAt: this.now().toISOString(),
      history: [{ status: 'placed', at: this.now().toISOString() }],
    };
    this.orders.push(order);
    cart.clear();
    return order;
  }

  get(number) {
    const order = this.orders.find((one) => one.number === Number(number));
    if (!order) throw notFound('That order');
    return order;
  }

  move(number, status) {
    const order = this.get(number);
    if (!NEXT[order.status].includes(status)) {
      throw new ShopError(`An order that is ${order.status} cannot become ${status}.`, 409);
    }
    order.status = status;
    order.history.push({ status, at: this.now().toISOString() });
    return order;
  }

  cancel(number) {
    return this.move(number, 'cancelled');
  }

  // The ones that count as sales.
  sales() {
    return this.orders.filter((order) => order.status !== 'cancelled');
  }
}
