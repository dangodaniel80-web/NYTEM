import { text, wholeNumber } from './validate.js';

export class Reviews {
  constructor(catalog, now = () => new Date()) {
    this.catalog = catalog;
    this.now = now;
    this.byProduct = new Map();
  }

  add(id, { stars, author, comment }) {
    this.catalog.get(id);
    const review = {
      stars: wholeNumber(stars, 'Stars', { min: 1, max: 5 }),
      author: text(author, 'Name', { max: 60 }),
      comment: text(comment, 'Comment', { max: 500 }),
      at: this.now().toISOString(),
    };
    this.byProduct.set(id, [review, ...this.for(id)]);
    return review;
  }

  // Newest first.
  for(id) {
    return this.byProduct.get(id) ?? [];
  }

  // The average with one decimal, or null when nobody wrote one yet.
  rating(id) {
    const reviews = this.for(id);
    if (reviews.length === 0) return null;
    const total = reviews.reduce((stars, review) => stars + review.stars, 0);
    return Math.round((total / reviews.length) * 10) / 10;
  }
}
