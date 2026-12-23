// An error that the visitor may see, with the HTTP status that goes with it.
export class ShopError extends Error {
  constructor(message, status = 400) {
    super(message);
    this.name = 'ShopError';
    this.status = status;
  }
}

export const notFound = (what) => new ShopError(`${what} was not found.`, 404);
