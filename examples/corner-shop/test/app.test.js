import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { createApp, createShop } from '../src/app.js';

describe('website', () => {
  let server;
  let address;
  let cookie = '';

  before(async () => {
    const products = [
      { id: 'milk', name: 'Milk', category: 'dairy', picture: '', price: 119, size: '1 l', stock: 5 },
    ];
    const coupons = [{ code: 'TEN', kind: 'percent', value: 10, minimum: 0 }];
    server = createApp(createShop({ products, coupons }));
    await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
    address = `http://127.0.0.1:${server.address().port}`;
  });

  after(() => server.close());

  async function call(path, method = 'GET', body) {
    const response = await fetch(address + path, {
      method,
      headers: { cookie, connection: 'close' },
      body: body && JSON.stringify(body),
    });
    cookie = response.headers.get('set-cookie')?.split(';')[0] ?? cookie;
    return { status: response.status, body: await response.text() };
  }

  it('shows the page, and nothing outside its folder', async () => {
    assert.match((await call('/')).body, /Corner Shop/);
    assert.equal((await call('/%2e%2e/package.json')).status, 404);
    assert.equal((await call('/nothing')).status, 404);
  });

  it('sells something from the first click to the order', async () => {
    const found = JSON.parse((await call('/api/products?q=milk')).body);
    assert.equal(found.total, 1);
    await call('/api/cart', 'POST', { id: 'milk', quantity: 2 });
    const cart = JSON.parse((await call('/api/coupon', 'POST', { code: 'ten' })).body);
    assert.equal(cart.price.discount, 24);
    const customer = { name: 'Sam', email: 'sam@example.com', address: '1 High Street' };
    const order = JSON.parse((await call('/api/orders', 'POST', customer)).body);
    assert.equal(order.status, 'placed');
    assert.equal(JSON.parse((await call('/api/cart')).body).lines.length, 0);
    assert.equal(JSON.parse((await call('/api/report')).body).orders, 1);
    assert.match((await call('/api/report.csv')).body, /^day,orders,total/);
  });

  it('explains what is wrong', async () => {
    const unknown = await call('/api/cart', 'POST', { id: 'gold' });
    assert.equal(unknown.status, 404);
    assert.match(unknown.body, /not found/);
    const response = await fetch(`${address}/api/cart`, { method: 'POST', body: '{' });
    assert.equal(response.status, 400);
  });
});
