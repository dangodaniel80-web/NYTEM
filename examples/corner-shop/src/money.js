// All prices are whole cents, so sums are exact.

export function format(cents) {
  const sign = cents < 0 ? '-' : '';
  const value = Math.abs(cents);
  return `${sign}$${Math.floor(value / 100)}.${String(value % 100).padStart(2, '0')}`;
}

export function percentOf(cents, percent) {
  return Math.round((cents * percent) / 100);
}

export function sum(amounts) {
  return amounts.reduce((total, amount) => total + amount, 0);
}
