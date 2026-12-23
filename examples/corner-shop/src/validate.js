import { ShopError } from './errors.js';

export function text(value, name, { min = 1, max = 200 } = {}) {
  if (typeof value !== 'string') throw new ShopError(`${name} is missing.`);
  const clean = value.trim();
  if (clean.length < min) throw new ShopError(`${name} needs at least ${min} characters.`);
  if (clean.length > max) throw new ShopError(`${name} can have at most ${max} characters.`);
  return clean;
}

export function wholeNumber(value, name, { min = 0, max = 1000 } = {}) {
  const number = typeof value === 'string' && value !== '' ? Number(value) : value;
  if (!Number.isInteger(number)) throw new ShopError(`${name} must be a whole number.`);
  if (number < min || number > max) {
    throw new ShopError(`${name} must be from ${min} to ${max}.`);
  }
  return number;
}

export function email(value) {
  const clean = text(value, 'Email').toLowerCase();
  if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(clean)) {
    throw new ShopError('That is not an email address.');
  }
  return clean;
}
