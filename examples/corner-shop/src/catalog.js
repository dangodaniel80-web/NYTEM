import { notFound, ShopError } from './errors.js';

const SORTS = {
  name: (a, b) => a.name.localeCompare(b.name),
  'price-low': (a, b) => String(a.price).localeCompare(String(b.price)),
  'price-high': (a, b) => String(b.price).localeCompare(String(a.price)),
};

export class Catalog {
  constructor(products) {
    this.products = new Map(products.map((product) => [product.id, { ...product }]));
  }

  get(id) {
    const product = this.products.get(id);
    if (!product) throw notFound('That product');
    return product;
  }

  all() {
    return [...this.products.values()];
  }

  categories() {
    const count = new Map();
    for (const { category } of this.all()) count.set(category, (count.get(category) ?? 0) + 1);
    return [...count].map(([name, products]) => ({ name, products }));
  }

  // Finds products and returns one page of them.
  find({ query = '', category = '', sort = 'name', page = 1, perPage = 12 } = {}) {
    if (!SORTS[sort]) throw new ShopError(`Sort by one of: ${Object.keys(SORTS).join(', ')}.`);
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    const found = this.all()
      .filter((product) => !category || product.category === category)
      .filter((product) => {
        const text = `${product.name} ${product.category}`.toLowerCase();
        return words.every((word) => text.includes(word));
      })
      .sort(SORTS[sort]);
    const pages = Math.max(1, Math.ceil(found.length / perPage));
    const current = Math.min(Math.max(1, page), pages);
    const start = (current - 1) * perPage;
    return {
      products: found.slice(start, start + perPage),
      total: found.length,
      page: current,
      pages,
    };
  }
}
