<script setup>
import SectionMark from './SectionMark.vue'
import VibeSticker from './VibeSticker.vue'

// hello_cycle of the playground (ports/hello_cycle), the template for new ports.
// Static, hand-marked text: k keyword, t type, c comment, s string, n number.
const cpp = `<span class="c">// A cycle node: each step reads the newest input and sends input × gain.</span>
<span class="k">class</span> <span class="t">HelloCycle</span> <span class="k">final</span> : <span class="k">public</span> <span class="t">hypha::CycleNode</span> {
  <span class="k">public</span>:
    <span class="t">Latest</span>&lt;<span class="t">std_msgs::Float64</span>&gt; input{*<span class="k">this</span>, <span class="s">"input"</span>};
    <span class="t">Output</span>&lt;<span class="t">std_msgs::Float64</span>&gt; output{*<span class="k">this</span>, <span class="s">"output"</span>};

    <span class="t">HelloCycle</span>()
        : gain_(hypha::config().required&lt;<span class="k">double</span>&gt;(<span class="s">"gain"</span>, hypha::constraints::finite())) {}

    <span class="k">void</span> step(<span class="k">const</span> <span class="t">hypha::CycleTime</span>&amp;) <span class="k">override</span> {
        <span class="k">if</span> (!input.usable()) <span class="k">return</span>;   <span class="c">// stale or silent: no output</span>
        <span class="t">std_msgs::Float64</span> message;
        message.data = input-&gt;data * gain_;
        output.send(message);
    }

  <span class="k">private</span>:
    <span class="k">double</span> gain_;
};`

const toml = `gain = <span class="n">2.0</span>

[cycle]
rate_hz = <span class="n">100.0</span>

[ports.inputs.input]
topic = <span class="s">"/hello/input"</span>
silence_ms = <span class="n">200</span>

[ports.outputs.output]
topic = <span class="s">"~/output"</span>`

const notes = [
  ['Latest', 'holds the newest sample of a topic, with its age. usable() is false when it is too old or its sender went silent.'],
  ['config()', 'reads the TOML file before the node exists. A refused value stops the start with exit code 78.', 'no means no 🛑'],
  ['runNode', 'loads the file, builds the node, runs the cycle and maps every way out to an exit code.'],
]
</script>

<template>
  <section id="code" class="snap-section page grid-12 content-center gap-y-12 py-[clamp(7rem,18vh,13rem)]">
    <div v-reveal class="col-span-12">
      <SectionMark number="04" title="What a node looks like" />
    </div>

    <h2 v-reveal="80" class="col-span-12 text-[clamp(2rem,4vw,3.4rem)] leading-[1.05] tracking-[-0.02em] lg:col-span-7">
      A step, its inputs and a file.
      <VibeSticker class="ml-2 align-middle text-base" :tilt="2" tone="sky">main character: step()</VibeSticker>
    </h2>

    <div v-reveal="180" class="col-span-12 space-y-6 lg:col-span-8">
      <figure>
        <figcaption class="label mb-3">hello_cycle.h</figcaption>
        <pre class="code-block overflow-x-auto border-l border-moss/40 bg-surface/60 py-6 pr-6 pl-6 text-[0.84rem] leading-[1.75]"><code v-html="cpp" /></pre>
      </figure>
      <figure class="md:ml-[16%]">
        <figcaption class="label mb-3">hello_cycle.toml</figcaption>
        <pre class="code-block overflow-x-auto border-l border-violet/40 bg-surface/60 py-6 pr-6 pl-6 text-[0.84rem] leading-[1.75]"><code v-html="toml" /></pre>
      </figure>
    </div>

    <dl v-reveal="360" class="col-span-12 space-y-8 self-end lg:col-span-3 lg:col-start-10">
      <div v-for="[term, text, sticker] in notes" :key="term">
        <dt class="code text-moss">{{ term }}</dt>
        <dd class="mt-2 text-[0.98rem] leading-[1.6] text-ink-soft">
          {{ text }}
          <VibeSticker v-if="sticker" class="ml-1 align-middle" :tilt="-2" tone="amber">{{ sticker }}</VibeSticker>
        </dd>
      </div>
      <div>
        <a href="https://github.com/sdig-vit-petrik/Hypha/blob/develop/docs/getting-started.md">Getting started ↗</a>
      </div>
    </dl>
  </section>
</template>

<style scoped>
.code-block { color: var(--color-ink-soft); tab-size: 4; }
.code-block :deep(.k) { color: var(--color-violet); }
.code-block :deep(.t) { color: var(--color-sky); }
.code-block :deep(.s) { color: var(--color-amber); }
.code-block :deep(.n) { color: var(--color-moss); }
.code-block :deep(.c) { color: var(--color-muted); font-style: italic; }
</style>
