const base = import.meta.env?.BASE_URL ?? '/';

export function appPath(path) {
  return base + path.slice(1);
}

export function appStorageKey(key) {
  return base === '/' ? key : base + key;
}
