import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';
import { Catalog } from './catalog.js';
import { Coupons } from './coupons.js';
import { ShopError } from './errors.js';
import { readPublic, versionOf } from './files.js';
import { Inventory } from './inventory.js';
import { Orders } from './orders.js';
import { priceOf } from './pricing.js';
import { salesCsv, summary } from './reports.js';
import { Reviews } from './reviews.js';
import { Router } from './router.js';
import { Sessions } from './sessions.js';

const PUBLIC = fileURLToPath(new URL('../public', import.meta.url));
const MOST_BYTES = 100_000;

async function readJson(request) {
  let body = '';
  for await (const chunk of request) {
    body += chunk;
    if (body.length > MOST_BYTES) throw new ShopError('That is too much text.', 413);
  }
  try {
    return body ? JSON.parse(body) : {};
  } catch {
    throw new ShopError('That is not valid JSON.');
  }
}

export function createShop({ products, coupons, now }) {
  const catalog = new Catalog(products);
  const inventory = new Inventory(catalog);
  return {
    catalog,
    inventory,
    coupons: new Coupons(coupons, now),
    orders: new Orders({ inventory, now }),
    reviews: new Reviews(catalog, now),
    sessions: new Sessions(catalog),
  };
}

function showCart(cart) {
  const lines = cart.lines();
  return { lines, coupon: cart.coupon?.code ?? null, price: priceOf(lines, cart.coupon) };
}

function routes(shop) {
  const { catalog, inventory, coupons, orders, reviews } = shop;
  const withRating = (product) => ({ ...product, rating: reviews.rating(product.id) });
  const started = Date.now();
  return new Router()
    .on('GET', '/api/version', async () => ({ version: `${started}-${await versionOf(PUBLIC)}` }))
    .on('GET', '/api/categories', () => catalog.categories())
    .on('GET', '/api/products', ({ query }) => {
      const found = catalog.find({
        query: query.get('q') ?? '',
        category: query.get('category') ?? '',
        sort: query.get('sort') ?? 'name',
        page: Number(query.get('page')) || 1,
      });
      return { ...found, products: found.products.map(withRating) };
    })
    .on('GET', '/api/products/:id', ({ params }) => ({
      ...withRating(catalog.get(params.id)),
      reviews: reviews.for(params.id),
    }))
    .on('POST', '/api/products/:id/reviews', ({ params, body }) => reviews.add(params.id, body))
    .on('GET', '/api/cart', ({ cart }) => showCart(cart))
    .on('POST', '/api/cart', ({ cart, body }) => showCart(cart.add(body.id, body.quantity)))
    .on('PUT', '/api/cart/:id', ({ cart, params, body }) =>
      showCart(cart.set(params.id, body.quantity)),
    )
    .on('DELETE', '/api/cart/:id', ({ cart, params }) => showCart(cart.remove(params.id)))
    .on('POST', '/api/coupon', ({ cart, body }) => {
      cart.coupon = coupons.check(body.code, priceOf(cart.lines()).subtotal);
      return showCart(cart);
    })
    .on('POST', '/api/orders', ({ cart, body }) => orders.place(cart, body))
    .on('GET', '/api/orders/:number', ({ params }) => orders.get(params.number))
    .on('POST', '/api/orders/:number/cancel', ({ params }) => orders.cancel(params.number))
    .on('GET', '/api/report', () => summary(orders, inventory))
    .on('GET', '/api/report.csv', () => ({ csv: salesCsv(orders) }));
}

export function createApp(shop) {
  const router = routes(shop);
  return createServer(async (request, response) => {
    const send = (status, body, type = 'application/json; charset=utf-8') => {
      response.writeHead(status, { 'Content-Type': type, 'Cache-Control': 'no-store' });
      response.end(body);
    };
    try {
      const url = new URL(request.url, 'http://localhost');
      const found = router.match(request.method, url.pathname);
      if (found) {
        const answer = await found.handler({
          params: found.params,
          query: url.searchParams,
          body: request.method === 'GET' ? {} : await readJson(request),
          cart: shop.sessions.cartFor(request, response),
        });
        if (answer.csv !== undefined) send(200, answer.csv, 'text/csv; charset=utf-8');
        else send(200, JSON.stringify(answer));
        return;
      }
      const file = request.method === 'GET' && (await readPublic(PUBLIC, url.pathname));
      if (file) send(200, file.body, file.type);
      else send(404, JSON.stringify({ error: 'There is nothing here.' }));
    } catch (error) {
      if (!(error instanceof ShopError)) console.error(error);
      const known = error instanceof ShopError;
      const message = known ? error.message : 'Something went wrong in the shop.';
      send(known ? error.status : 500, JSON.stringify({ error: message }));
    }
  });
}
