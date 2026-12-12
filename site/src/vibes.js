import { ref, watch } from 'vue'

// The margin stickers: on by default, off for the reading that wants none. Kept per browser.
const KEY = 'hypha-vibes'
const stored = typeof localStorage === 'undefined' ? null : localStorage.getItem(KEY)

export const vibes = ref(stored !== 'off')

watch(vibes, (on) => localStorage.setItem(KEY, on ? 'on' : 'off'))
