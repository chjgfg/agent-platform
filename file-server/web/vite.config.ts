import { defineConfig } from 'vite';

// 开发时由 Vite 代理，发布时 dist 直接由 Rust 文件服务托管到同一端口。
export default defineConfig({ server: { port: 5174, proxy: {
  '/api': 'http://127.0.0.1:8090', '/share': 'http://127.0.0.1:8090',
} } });
