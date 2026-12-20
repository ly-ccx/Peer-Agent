async function (x, y) {
  const canvas = this
  if (!(canvas instanceof HTMLCanvasElement) || canvas.getRootNode() !== document) return false
  const hittable = () => canvas.isConnected && window === window.top &&
    canvas.checkVisibility({opacityProperty: true, visibilityProperty: true}) &&
    !canvas.closest('a,button,label,form,[inert],[contenteditable],[aria-disabled="true"]') &&
    document.elementFromPoint(x, y) === canvas
  if (!hittable()) return false
  const before = canvas.getBoundingClientRect()
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  const after = canvas.getBoundingClientRect()
  return hittable() && ['x','y','width','height'].every(key => before[key] === after[key])
}
