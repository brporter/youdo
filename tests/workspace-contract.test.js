import { expect, test } from 'vitest';
import { validateWorkspace } from '../src/validation.js';
import fixture from './fixtures/workspace-contract.json';

test.each(fixture.cases)('workspace contract $path = $value', ({ path, value, valid }) => {
  const data = structuredClone(fixture.base);
  const keys = path.slice(1).split('/');
  const field = keys.pop();
  const parent = keys.reduce((record, key) => record[key], data);
  parent[field] = value;
  if (valid) expect(validateWorkspace(data)).toEqual(data);
  else expect(() => validateWorkspace(data)).toThrow();
});
