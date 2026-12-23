import { readFile, readdir, stat } from 'node:fs/promises';
import { extname, join, normalize, sep } from 'node:path';

const TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
};

// Reads a file of the website. Anything outside its folder does not exist.
export async function readPublic(folder, path) {
  const full = normalize(join(folder, path === '/' ? 'index.html' : path));
  if (!full.startsWith(folder + sep) || !TYPES[extname(full)]) return null;
  try {
    return { body: await readFile(full), type: TYPES[extname(full)] };
  } catch {
    return null;
  }
}

// Changes when a file of the website changes, so that the open page can load itself again.
export async function versionOf(folder) {
  const names = await readdir(folder);
  const times = await Promise.all(names.map(async (name) => (await stat(join(folder, name))).mtimeMs));
  return Math.max(...times);
}
