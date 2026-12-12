import { createApp } from 'vue'
import './style.css'
import { initTheme } from './composables/useTheme'
import App from './App.vue'

initTheme()
createApp(App).mount('#app')
