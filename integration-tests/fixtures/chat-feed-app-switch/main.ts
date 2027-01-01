/// <reference types="vite/client" />
import { mount } from 'svelte';
import Host from './Host.svelte';

const shell = document.createElement('div');
document.body.style.margin = '0';
shell.style.height = `${Number(new URLSearchParams(location.search).get('height') ?? 800)}px`;
document.body.append(shell);
const heights = Array.from({ length: 90 }, (_, index) => {
  const noise = (index * 7919) % 97 / 97;
  return index % 2 === 0 ? 34 + Math.floor(noise * 14) : 0;
});
mount(Host, {
  target: shell,
  props: {
    heights,
    onReady(value: unknown) {
      Object.assign(window, { feed: value });
    },
  },
});
