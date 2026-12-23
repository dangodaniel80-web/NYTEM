// Matches a method and a path such as /api/products/:id.
export class Router {
  constructor() {
    this.routes = [];
  }

  on(method, path, handler) {
    this.routes.push({ method, parts: path.split('/'), handler });
    return this;
  }

  match(method, path) {
    const parts = path.split('/');
    for (const route of this.routes) {
      if (route.method !== method || route.parts.length !== parts.length) continue;
      const params = {};
      const fits = route.parts.every((part, i) => {
        if (!part.startsWith(':')) return part === parts[i];
        params[part.slice(1)] = decodeURIComponent(parts[i]);
        return parts[i] !== '';
      });
      if (fits) return { handler: route.handler, params };
    }
    return null;
  }
}
