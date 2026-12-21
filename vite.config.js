import { defineConfig } from 'vite';

export default defineConfig({
  base: process.env.YOUDO_BASE_PATH ? `${process.env.YOUDO_BASE_PATH}/` : '/',
  server: {
    proxy: {
      '/api': { target: 'http://127.0.0.1:8080', ws: true },
      '/auth': 'http://127.0.0.1:8080',
    },
  },
});
