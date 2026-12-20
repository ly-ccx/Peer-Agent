import { useLayoutEffect, useRef } from 'react';

const BUBBLE_SELECTOR =
  ':scope > .bot-reply-body, :scope > .bot-continuous-paragraphs > .bot-reply-body, :scope > .bot-narration:not(.bot-continuous-paragraphs) .markdown-content > *, '
  + ':scope > .bot-cards > .bot-stopped-reply > .bot-reply-body, '
  + ':scope > .bot-cards > .bot-unavailable-reply > .bot-reply-body';

interface FooterJob {
  readonly footer: HTMLDivElement;
  readonly reply: HTMLElement;
  readonly resize: ResizeObserver;
  observed: Element[];
  lastKey: string;
}

interface MeasuredFooter {
  readonly job: FooterJob;
  readonly bubbles: HTMLElement[];
  readonly marginInlineStart: string;
  readonly width: string;
  readonly minWidth: string;
  readonly maxWidth: string;
  readonly key: string;
}

// Shared two-phase (Read ALL, then Write ALL) rAF batcher prevents O(N^2)
// interleaved getBoundingClientRect/getComputedStyle -> style-write layout thrashing
// across all mounted replies whenever a sidebar or window resizes.
const pendingJobs = new Set<FooterJob>();
let flushFrame: number | null = null;

function readJob(job: FooterJob): MeasuredFooter | null {
  const { footer, reply } = job;
  if (!footer.isConnected || !reply.isConnected) return null;
  const bubbles = [...reply.querySelectorAll<HTMLElement>(BUBBLE_SELECTOR)];
  const target = [...bubbles].reverse().find(node => node.getBoundingClientRect().width > 0);
  const bounds = target?.getBoundingClientRect();
  const parent = reply.getBoundingClientRect();
  const style = target ? getComputedStyle(target) : null;
  const start = style ? parseFloat(style.paddingLeft) + parseFloat(style.borderLeftWidth) : 14;
  const end = style ? parseFloat(style.paddingRight) + parseFloat(style.borderRightWidth) : 14;
  const padStart = Number.isFinite(start) ? start : 14;
  const padEnd = Number.isFinite(end) ? end : 14;
  let marginInlineStart: string;
  let width: string;
  let minWidth: string;
  let maxWidth: string;
  if (!bounds) {
    marginInlineStart = `${padStart}px`;
    width = 'fit-content';
    minWidth = '';
    maxWidth = `calc(100% - ${padStart + padEnd}px)`;
  } else {
    const offsetStart = Math.max(0, bounds.left - parent.left + padStart);
    const inner = Math.max(0, bounds.width - padStart - padEnd);
    const available = Math.max(0, parent.width - offsetStart - padEnd);
    marginInlineStart = `${offsetStart}px`;
    width = `${inner}px`;
    minWidth = 'fit-content';
    maxWidth = `${Math.max(inner, available)}px`;
  }
  const key = `${marginInlineStart}|${width}|${minWidth}|${maxWidth}`;
  return { job, bubbles, marginInlineStart, width, minWidth, maxWidth, key };
}

function writeMeasured(measured: MeasuredFooter) {
  const { job, bubbles, marginInlineStart, width, minWidth, maxWidth, key } = measured;
  if (job.lastKey !== key) {
    job.lastKey = key;
    const { style } = job.footer;
    style.boxSizing = 'border-box';
    style.alignSelf = 'flex-start';
    style.flex = '0 1 auto';
    style.paddingInlineStart = '0';
    style.paddingInlineEnd = '0';
    style.marginInlineStart = marginInlineStart;
    style.width = width;
    style.minWidth = minWidth;
    style.maxWidth = maxWidth;
  }
  if (job.observed.length !== bubbles.length || job.observed.some((node, index) => node !== bubbles[index])) {
    job.observed.forEach(node => job.resize.unobserve(node));
    job.observed = bubbles;
    job.observed.forEach(node => job.resize.observe(node));
  }
}

function flushBatch() {
  flushFrame = null;
  const batch = [...pendingJobs];
  pendingJobs.clear();
  // Phase 1: read all DOM metrics in a single layout pass
  const measurements: MeasuredFooter[] = [];
  for (const job of batch) {
    const measured = readJob(job);
    if (measured) measurements.push(measured);
  }
  // Phase 2: apply only changed style writes with zero interleaved reads
  for (const measured of measurements) writeMeasured(measured);
}

function scheduleJob(job: FooterJob) {
  pendingJobs.add(job);
  if (flushFrame === null) flushFrame = requestAnimationFrame(flushBatch);
}

/** Follow the last displayed text column, including streamed paragraphs and drawer reflow. */
export function useReplyFooterBounds() {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const footer = ref.current, reply = footer?.parentElement;
    if (!footer || !reply) return;
    let job: FooterJob;
    const onChange = () => scheduleJob(job);
    const resize = new ResizeObserver(onChange);
    job = { footer, reply, resize, observed: [], lastKey: '' };
    resize.observe(reply);
    const mutation = new MutationObserver(onChange);
    mutation.observe(reply, { childList: true, subtree: true });
    // Initial sync alignment batched cleanly without cascading writes
    const initial = readJob(job);
    if (initial) writeMeasured(initial);
    return () => {
      pendingJobs.delete(job);
      resize.disconnect();
      mutation.disconnect();
    };
  }, []);
  return ref;
}
