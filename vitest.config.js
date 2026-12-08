import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    coverage: {
      include: ['src/**/*.{js,jsx}'],
      reporter: ['text', 'html'],
      thresholds: { lines: 100, functions: 100 },
    },
  },
});
