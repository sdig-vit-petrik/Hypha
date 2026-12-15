// v-reveal: the element fades, rises and unblurs as it scrolls into view, driven by the scroll
// position itself (CSS animation-timeline: view(), style.css). v-reveal="160" starts it a little
// later in the element's entry, for a stagger. Without scroll timelines the element simply shows.

export const reveal = {
  mounted(el, binding) {
    el.dataset.reveal = ''
    if (binding.value) el.style.setProperty('--reveal-shift', `${Math.min(binding.value / 40, 10)}rem`)
  },
}
