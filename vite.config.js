import { defineConfig } from 'vite';

export default defineConfig({
  base: process.env.YOUDO_BASE_PATH ? `${process.env.YOUDO_BASE_PATH}/` : '/',
  server: {
    proxy: {
      '/api': 'http://127.0.0.1:8080',
      '/auth': 'http://127.0.0.1:8080',
      ...(process.env.YOUDO_LOCAL_DASHBOARD === '1' && {
        '^/admin/telemetry(?:/|[?]|$)': { target: 'http://dashboard-gate:8080', changeOrigin: false },
      }),
    },
  },
});
