import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { viteSingleFile } from 'vite-plugin-singlefile'
import tailwindcss from 'tailwindcss'

export default defineConfig({
  plugins: [vue(), viteSingleFile()],
  define: {
    __APP_BUILD_INFO__: JSON.stringify({
      version: process.env.npm_package_version,
      gitSha: process.env.GIT_SHA?.slice(0, 7) || 'local'
    })
  },
  css: { postcss: { plugins: [tailwindcss({ content: ['./index.html', './src/**/*.{vue,js}'] })] } },
  build: { outDir: '../web_ui', emptyOutDir: true }
})
