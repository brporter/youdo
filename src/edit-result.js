export function afterEdit(result, finish) {
  return result instanceof Promise ? result.then(finish) : finish(result);
}
