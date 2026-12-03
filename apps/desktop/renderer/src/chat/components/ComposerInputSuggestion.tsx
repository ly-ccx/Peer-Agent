import { memo, useLayoutEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { InputCandidate } from '@peer-agent/protocol';
import type { useInputPrediction } from '../hooks/useInputPrediction';
import './input-prediction.css';

function ComposerInputSuggestionOverlay({ prediction, candidate, text, i18n }: {
  readonly prediction: ReturnType<typeof useInputPrediction>;
  readonly candidate: InputCandidate;
  readonly text: string;
  readonly i18n: I18nRuntime;
}) {
  const mirror = useRef<HTMLDivElement>(null), suffix = useRef<HTMLSpanElement>(null);
  const [fits, setFits] = useState(false);
  useLayoutEffect(() => {
    const node = prediction.textareaRef.current, overlay = mirror.current;
    if (!node || !overlay || typeof ResizeObserver !== 'function') {
      prediction.markPresented(false); setFits(false); return;
    }
    let frame = 0;
    let previousGeometry: string | undefined;
    let styleDirty = true;
    let fontMetricsDirty = false;
    let mirrorStyle: Record<string, string> = {};
    let appliedStyles: Record<string, string> = {};
    const range = document.createRange();
    const measure = () => {
      const parent = node.parentElement;
      if (!parent || !suffix.current) return;
      const field = node.getBoundingClientRect(), host = parent.getBoundingClientRect();
      const left = field.left - host.left - parent.clientLeft + parent.scrollLeft;
      const top = field.top - host.top - parent.clientTop + parent.scrollTop;
      const { scrollTop, scrollLeft } = node;
      const geometry = [left, top, field.width, field.height, scrollTop, scrollLeft].join(':');
      if (!styleDirty && geometry === previousGeometry) return;
      if (styleDirty) {
        const style = getComputedStyle(node);
        mirrorStyle = {
          fontFamily: style.fontFamily, fontSize: style.fontSize, fontWeight: style.fontWeight, fontStyle: style.fontStyle,
          fontStretch: style.fontStretch, fontVariant: style.fontVariant, fontKerning: style.fontKerning,
          fontFeatureSettings: style.fontFeatureSettings, fontVariationSettings: style.fontVariationSettings,
          lineHeight: style.lineHeight, letterSpacing: style.letterSpacing, padding: style.padding, borderWidth: style.borderWidth,
          borderStyle: 'solid', borderColor: 'transparent', textIndent: style.textIndent, textAlign: style.textAlign,
          tabSize: style.tabSize, overflowWrap: style.overflowWrap, wordBreak: style.wordBreak, direction: style.direction,
        };
        styleDirty = false;
      }
      const styles = { ...mirrorStyle, left: `${left}px`, top: `${top}px`, width: `${field.width}px`, height: `${field.height}px` };
      const changedStyles = Object.entries(styles).filter(([name, value]) => appliedStyles[name] !== value);
      if (geometry === previousGeometry && !fontMetricsDirty && !changedStyles.length) return;
      previousGeometry = geometry;
      fontMetricsDirty = false;
      if (changedStyles.length) Object.assign(overlay.style, Object.fromEntries(changedStyles));
      appliedStyles = styles;
      if (overlay.scrollTop !== scrollTop) overlay.scrollTop = scrollTop;
      if (overlay.scrollLeft !== scrollLeft) overlay.scrollLeft = scrollLeft;
      const suffixNode = suffix.current;
      const fullText = candidate.insertionText;
      const fitsInside = (rects: readonly DOMRect[]) => rects.length > 0 && rects.every(rect =>
        rect.top >= field.top - 1 && rect.bottom <= field.bottom + 1
        && rect.left >= field.left - 1 && rect.right <= field.right + 1);
      const measureRects = (value: string) => {
        if (suffixNode.textContent !== value) suffixNode.textContent = value;
        range.selectNodeContents(suffixNode);
        return [...range.getClientRects()];
      };
      const fullRects = measureRects(fullText);
      let inside = fitsInside(fullRects);
      // When the composer starts at single-line height, a longer suggestion can wrap past field.bottom.
      // Clip the visual ghost preview with an ellipsis so the suggestion and Tab affordance remain usable
      // while accepting still inserts the full candidate.insertionText.
      if (!inside && fullRects.length > 0
        && fullRects[0].top >= field.top - 1 && fullRects[0].bottom <= field.bottom + 1
        && fullRects[0].left >= field.left - 1) {
        const chars = Array.from(fullText);
        let lo = 1, hi = chars.length - 1, best = 0;
        while (lo <= hi) {
          const mid = (lo + hi) >> 1;
          if (fitsInside(measureRects(`${chars.slice(0, mid).join('')}…`))) {
            best = mid;
            lo = mid + 1;
          } else {
            hi = mid - 1;
          }
        }
        if (best > 0) {
          suffixNode.textContent = `${chars.slice(0, best).join('')}…`;
          inside = true;
        } else {
          suffixNode.textContent = fullText;
        }
      }
      overlay.style.visibility = inside ? 'visible' : 'hidden';
      prediction.markPresented(inside); setFits(inside);
    };
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => { frame = 0; measure(); });
    };
    const refreshStyle = () => { styleDirty = true; schedule(); };
    const refreshFonts = () => { fontMetricsDirty = true; refreshStyle(); };
    const observer = new ResizeObserver(refreshStyle); observer.observe(node);
    const appearance = typeof MutationObserver === 'function' ? new MutationObserver(refreshStyle) : null;
    appearance?.observe(document.documentElement, { attributes: true });
    appearance?.observe(document.body, { attributes: true });
    node.addEventListener('scroll', schedule); window.addEventListener('resize', refreshStyle);
    document.fonts?.addEventListener('loadingdone', refreshFonts);
    measure();
    return () => { observer.disconnect(); appearance?.disconnect(); cancelAnimationFrame(frame); node.removeEventListener('scroll', schedule);
      window.removeEventListener('resize', refreshStyle); document.fonts?.removeEventListener('loadingdone', refreshFonts); prediction.markPresented(false); };
  }, [candidate, text, prediction.textareaRef]);
  return <>
    <div ref={mirror} className="input-prediction-mirror" aria-hidden="true">
      <span className="input-prediction-prefix">{text}</span><span ref={suffix}>{candidate.insertionText}</span>
    </div>
    {fits ? <>
      <button type="button" className="input-prediction-accept" data-prediction-accept="true" data-prediction-instance={candidate.composerInstanceId}
        aria-label={`${i18n.t('inputPrediction.accept')}: ${candidate.insertionText}`}
        aria-disabled={prediction.view.status === 'accepting'}
        onPointerDown={event => event.preventDefault()} onClick={prediction.accept}>
        <kbd>Tab</kbd><span>{i18n.t('inputPrediction.accept')}</span>
      </button>
      <span className="input-prediction-status" role="status">{i18n.t('inputPrediction.available')} {candidate.insertionText}</span>
    </> : null}
  </>;
}

export const ComposerInputSuggestion = memo(function ComposerInputSuggestion({ prediction, text, i18n }: {
  readonly prediction: ReturnType<typeof useInputPrediction>;
  readonly text: string;
  readonly i18n: I18nRuntime;
}) {
  const candidate = prediction.view.candidate;
  if (!candidate) return null;
  return <ComposerInputSuggestionOverlay prediction={prediction} candidate={candidate} text={text} i18n={i18n} />;
});
