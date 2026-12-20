async function () {
  const el = this
  if (!(el instanceof Element) || !el.isConnected) return {error:'stale'}
  if (el.closest('[inert]') || el.matches(':disabled,[aria-disabled="true"]')) return {error:'unavailable'}
  if (el.matches('input[type=file]') !== Boolean(arguments[1])) return {error:'transfer'}
  if (el.matches('input[type=password],input[autocomplete^="cc-" i],input[autocomplete*="password" i]')) return {error:'sensitive'}
  const rect = () => el.getBoundingClientRect()
  const before = rect()
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  if (!el.isConnected) return {error:'stale'}
  const r = rect()
  if (r.width <= 0 || r.height <= 0 || !el.checkVisibility({opacityProperty:true,visibilityProperty:true}) ||
      ['x','y','width','height'].some(k=>r[k]!==before[k])) return {error:'unavailable'}
  const root = el.getRootNode()
  const within = (x,y) => {
    const hit = root.elementFromPoint(x,y)
    if (!hit || (hit!==el && !el.contains(hit))) return false
    let tree = root
    while (tree instanceof ShadowRoot) {
      const host = tree.host
      tree = host.getRootNode()
      if (tree.elementFromPoint(x,y)!==host) return false
    }
    return true
  }
  for (const fy of [.5,.2,.8,.05,.95]) for (const fx of [.5,.2,.8,.05,.95]) {
    let x = r.x + fx*r.width, y = r.y + fy*r.height
    if (!within(x,y)) continue
    let w = window
    // Same-session descendants use their top-level session's CSS coordinates.
    // A separate OOPIF session dispatches directly in its own viewport.
    if (arguments[0]) {
      while (w !== w.top) {
        let frame
        try {frame=w.frameElement} catch {return {error:'unavailable'}}
        if (!frame || frame.offsetWidth === 0) return {error:'unavailable'}
        const box=frame.getBoundingClientRect()
        if (box.width!==frame.offsetWidth || box.height!==frame.offsetHeight) return {error:'unavailable'}
        x += box.left+frame.clientLeft; y += box.top+frame.clientTop
        if (frame.getRootNode().elementFromPoint(x,y)!==frame) return {error:'unavailable'}
        w=w.parent
      }
    }
    return {x,y,checked:el.matches(':checked'),form:!!el.form,
      submit:el.matches('button[type=submit],button:not([type]),input[type=submit],input[type=image]') && !!el.form}
  }
  return {error:'unavailable'}
}
