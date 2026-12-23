const $ = (id) => document.getElementById(id);
const money = (cents) => `$${(cents / 100).toFixed(2)}`;
const view = { q: '', category: '', sort: 'name', page: 1 };

// Makes an element. Text is always added as text, never as HTML, and null adds nothing.
function el(tag, props = {}, ...children) {
  const element = Object.assign(document.createElement(tag), props);
  element.append(...children.filter((child) => child !== null));
  return element;
}

async function api(path, method = 'GET', body) {
  const response = await fetch(`/api${path}`, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: body && JSON.stringify(body),
  });
  const answer = await response.json();
  if (!response.ok) throw new Error(answer.error);
  return answer;
}

function say(message, wrong = false) {
  $('message').textContent = message;
  $('message').className = wrong ? 'wrong' : '';
}

// Runs something that can fail, and shows why it did.
const attempt = (action) => action().catch((error) => say(error.message, true));

function choice(label, current, onclick) {
  const button = el('button', { textContent: label, onclick });
  button.setAttribute('aria-current', current);
  return button;
}

async function showCategories() {
  const categories = await api('/categories');
  const pick = (category) => () => {
    Object.assign(view, { category, page: 1 });
    attempt(showCategories);
    attempt(showShelf);
  };
  $('categories').replaceChildren(
    choice('Everything', view.category === '', pick('')),
    ...categories.map(({ name, products }) =>
      choice(`${name} (${products})`, view.category === name, pick(name)),
    ),
  );
}

function productCard(product) {
  const stars = product.rating === null ? '' : `, ${product.rating} of 5 stars`;
  return el(
    'article',
    { className: 'product' },
    el('div', { className: 'picture', textContent: product.picture }),
    el(
      'div',
      { className: 'edge' },
      el('div', { className: 'price', textContent: money(product.price) }),
      el('p', { className: 'name', textContent: product.name }),
      el('p', { className: 'small', textContent: `${product.size}${stars}` }),
      el('button', {
        textContent: product.stock === 0 ? 'Sold out' : 'Add to cart',
        disabled: product.stock === 0,
        onclick: () =>
          attempt(async () => {
            showCart(await api('/cart', 'POST', { id: product.id }));
            say(`${product.name} added.`);
          }),
      }),
    ),
  );
}

async function showShelf() {
  const { products, total, page, pages } = await api(`/products?${new URLSearchParams(view)}`);
  const none = el('p', { textContent: 'Nothing on the shelves matches that.' });
  $('shelf').replaceChildren(...(total === 0 ? [none] : products.map(productCard)));
  const numbers = Array.from({ length: pages }, (_, i) => i + 1);
  $('pages').replaceChildren(
    ...numbers.map((number) =>
      choice(String(number), number === page, () => {
        view.page = number;
        attempt(showShelf);
      }),
    ),
  );
}

function cartLine(line) {
  const quantity = el('input', {
    type: 'number',
    min: 0,
    max: 20,
    value: line.quantity,
    onchange: () =>
      attempt(async () =>
        showCart(await api(`/cart/${line.id}`, 'PUT', { quantity: Number(quantity.value) })),
      ),
  });
  quantity.setAttribute('aria-label', `How many of ${line.name}`);
  return el(
    'div',
    { className: 'line' },
    el('span', { textContent: `${line.picture} ${line.name}` }),
    quantity,
    el('span', { textContent: money(line.total) }),
  );
}

function showCart({ lines, coupon, price }) {
  const empty = lines.length === 0;
  $('coupon').hidden = empty;
  $('checkout').hidden = empty;
  if (empty) {
    $('cart').replaceChildren(el('p', { textContent: 'Nothing in it yet.' }));
    return;
  }
  const rows = [
    ['Goods', money(price.subtotal)],
    ...(price.discount ? [[`Coupon ${coupon}`, `-${money(price.discount)}`]] : []),
    ['Shipping', price.shipping === 0 ? 'Free' : money(price.shipping)],
    ['Tax', money(price.tax)],
  ];
  const sums = el(
    'dl',
    { className: 'sums' },
    ...rows.flatMap(([name, value]) => [
      el('dt', { textContent: name }),
      el('dd', { textContent: value }),
    ]),
    el('dt', { className: 'total', textContent: 'Total' }),
    el('dd', { className: 'total', textContent: money(price.total) }),
  );
  const more = `${money(price.untilFreeShipping)} more for free shipping.`;
  const hint = price.shipping === 0 ? [] : [el('p', { className: 'small', textContent: more })];
  $('cart').replaceChildren(...lines.map(cartLine), sums, ...hint);
}

$('search').oninput = (event) => {
  Object.assign(view, { q: event.target.value, page: 1 });
  attempt(showShelf);
};

$('sort').onchange = (event) => {
  Object.assign(view, { sort: event.target.value, page: 1 });
  attempt(showShelf);
};

$('coupon').onsubmit = (event) => {
  event.preventDefault();
  const { code } = Object.fromEntries(new FormData(event.target));
  attempt(async () => {
    showCart(await api('/coupon', 'POST', { code }));
    say('Coupon used.');
  });
};

$('checkout').onsubmit = (event) => {
  event.preventDefault();
  attempt(async () => {
    const order = await api('/orders', 'POST', Object.fromEntries(new FormData(event.target)));
    say(`Thank you. Your order number is ${order.number}.`);
    showCart(await api('/cart'));
    await showShelf();
  });
};

// Loads the page again when the code changes, so you see each change as it is made.
let version = null;
setInterval(async () => {
  const now = await api('/version').catch(() => null);
  if (!now) return;
  if (version !== null && version !== now.version) location.reload();
  version = now.version;
}, 1000);

attempt(showCategories);
attempt(showShelf);
attempt(async () => showCart(await api('/cart')));
