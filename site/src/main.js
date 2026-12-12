import { createApp } from 'vue'
import App from './App.vue'
import { reveal } from './reveal.js'
import '@fontsource-variable/bricolage-grotesque/opsz.css'
import '@fontsource-variable/instrument-sans'
import './style.css'

createApp(App).directive('reveal', reveal).mount('#app')
