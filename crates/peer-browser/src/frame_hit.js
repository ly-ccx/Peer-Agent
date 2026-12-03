function (x, y, childWidth, childHeight) {
  if (this.ownerDocument !== document) return 'different_document'
  if (!(this instanceof HTMLIFrameElement) || !this.isConnected ||
      !this.checkVisibility({opacityProperty:true,visibilityProperty:true})) return false
  for (let e = this; e; e = e.parentElement || e.getRootNode().host) {
    const style = getComputedStyle(e)
    if (style.transform !== 'none' || style.rotate !== 'none' ||
        style.perspective !== 'none' || style.scale !== 'none') return false
  }
  const box = this.getBoundingClientRect()
  if (!childWidth || !childHeight || !box.width || !box.height || !this.offsetWidth || !this.offsetHeight) return false
  const sx = box.width / this.offsetWidth
  const sy = box.height / this.offsetHeight
  const px = box.left + sx * (this.clientLeft + x * this.clientWidth / childWidth)
  const py = box.top + sy * (this.clientTop + y * this.clientHeight / childHeight)
  let element = this
  while (element) {
    const root = element.getRootNode()
    if (root.elementFromPoint(px,py) !== element) return false
    element = root.host
  }
  return [px,py]
}
