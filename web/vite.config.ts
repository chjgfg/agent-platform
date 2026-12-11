import { defineConfig } from 'vite';

// 开发代理将浏览器 API 请求发给 Rust 后端，避免前端直接持有数据库配置。
export default defineConfig({ server: { port: 5173, proxy: {
  '/api': 'http://127.0.0.1:8080', '/health': 'http://127.0.0.1:8080', '/ready': 'http://127.0.0.1:8080',
} } });
