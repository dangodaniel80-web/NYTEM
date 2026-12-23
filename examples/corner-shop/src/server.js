import { readFile } from 'node:fs/promises';
import { createApp, createShop } from './app.js';

const read = async (name) =>
  JSON.parse(await readFile(new URL(`../data/${name}.json`, import.meta.url), 'utf8'));

const shop = createShop({ products: await read('products'), coupons: await read('coupons') });
const port = Number(process.env.PORT) || 3000;

// Only this computer can open it.
createApp(shop).listen(port, '127.0.0.1', () => {
  console.log(`Corner Shop is open: http://localhost:${port}`);
});
