import { randomUUID } from 'node:crypto';
import { Cart } from './cart.js';

const NAME = 'visitor';

// Gives every visitor a cart of their own, found by a cookie.
export class Sessions {
  constructor(catalog) {
    this.catalog = catalog;
    this.carts = new Map();
  }

  cartFor(request, response) {
    const cookies = (request.headers.cookie ?? '').split(';').map((one) => one.trim());
    const known = cookies.find((one) => one.startsWith(`${NAME}=`))?.slice(NAME.length + 1);
    if (known && this.carts.has(known)) return this.carts.get(known);
    const id = randomUUID();
    const cart = new Cart(this.catalog);
    this.carts.set(id, cart);
    response.setHeader('Set-Cookie', `${NAME}=${id}; Path=/; HttpOnly; SameSite=Lax`);
    return cart;
  }
}
