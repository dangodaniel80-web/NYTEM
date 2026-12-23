# Corner Shop: a bigger practice project for triple-m

A grocery website in JavaScript: products, search, a cart, coupons, orders, stock, reviews and sales reports. It has three bugs on purpose. Two of them can be seen on the page.

It needs [Node.js](https://nodejs.org) 20 or newer, and nothing else.

## Open it

Open this folder in VS Code, then open two terminals there.

**Terminal 1, the website.** Then open http://localhost:3000 in your browser. The page loads itself again when the code changes.

```bash
npm start
```

**Terminal 2, triple-m:**

```bash
triple-m
```

Carts and orders are kept in memory only, so they are gone when the server starts again.

## Jobs to try

1. `Explain this project in simple words. Do not change anything.`
2. `Run the tests, find what is broken and fix it. Do not change the tests.`
3. `Show "Only 3 left" in red under a product on the page when its stock is 5 or less, with the real number.`
4. `Add a coupon kind "biggest-line" that takes a percentage off only the most expensive line in the cart. Add tests to test/pricing.test.js.`

## Where things are

| Folder | What is in it |
|---|---|
| `src/` | The server. `app.js` has the web addresses, the other files have one subject each |
| `public/` | The page: `index.html`, `style.css` and `shop.js` |
| `data/` | The products and coupons |
| `test/` | The tests. Run them with `npm test` |
