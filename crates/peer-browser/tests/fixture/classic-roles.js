(() => {
    function queryDeep(root, css) {
  if (!root || !css) return null;
  try {
    const hit = root.querySelector(css);
    if (hit) return hit;
  } catch {
    return null;
  }
  const walk = root.querySelectorAll ? root.querySelectorAll('*') : [];
  for (const node of walk) {
    if (node.shadowRoot) {
      const nested = queryDeep(node.shadowRoot, css);
      if (nested) return nested;
    }
  }
  return null;
}
    let doc = document;
    const root = doc.body || doc.documentElement; if (!root) return null;
    const IMPLICIT = {"A":"link","BUTTON":"button","INPUT":null,"TEXTAREA":"textbox","SELECT":"combobox","SUMMARY":"button","H1":"heading","H2":"heading","H3":"heading","H4":"heading","H5":"heading","H6":"heading","IMG":"img","NAV":"navigation","MAIN":"main","HEADER":"banner","FOOTER":"contentinfo","ASIDE":"complementary","FORM":"form","TABLE":"table","LI":"listitem","UL":"list","OL":"list","OPTION":"option","LABEL":null};
    const INPUT_ROLES = {"button":"button","submit":"button","reset":"button","checkbox":"checkbox","radio":"radio","range":"slider","search":"searchbox","email":"textbox","password":"textbox","tel":"textbox","url":"textbox","text":"textbox","number":"spinbutton"};
    const NAME_MAX = 80;
    const MAX = 80;
    function compactCss(el) {
  if (!el || el.nodeType !== 1) return '';
  if (el.id && typeof el.id === 'string' && /^[A-Za-z][\w:-]*$/.test(el.id)) return '#' + el.id;
  const tag = String(el.tagName || '').toLowerCase();
  const cls = typeof el.className === 'string'
    ? el.className.trim().split(/\s+/).filter((c) => /^[A-Za-z][\w:-]*$/.test(c)).slice(0, 2)
    : [];
  const classPart = cls.length ? '.' + cls.join('.') : '';
  const type = el.getAttribute && el.getAttribute('type');
  const typePart = type && /^[A-Za-z0-9_-]+$/.test(type) ? '[type="' + type + '"]' : '';
  const name = el.getAttribute && el.getAttribute('name');
  const namePart = name && /^[A-Za-z][\w:-]*$/.test(name) ? '[name="' + name + '"]' : '';
  return tag + classPart + typePart + namePart;
}
function accessibleName(el, doc, nameMax) {
  const labelled = el.getAttribute && el.getAttribute('aria-labelledby');
  if (labelled) {
    const parts = labelled.split(/\s+/).map((id) => doc.getElementById(id)?.textContent?.trim()).filter(Boolean);
    if (parts.length) return parts.join(' ').slice(0, nameMax);
  }
  const label = (el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('alt') || el.getAttribute('title') || el.getAttribute('placeholder'))) || '';
  if (label) return String(label).trim().slice(0, nameMax);
  if (el.labels && el.labels[0] && el.labels[0].textContent) return String(el.labels[0].textContent).trim().slice(0, nameMax);
  const text = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
  return text.slice(0, nameMax);
}
function roleOf(el, implicit, inputRoles) {
  const explicit = el.getAttribute && el.getAttribute('role');
  if (explicit) return explicit.trim();
  const tag = el.tagName;
  if (tag === 'INPUT') {
    const type = ((el.getAttribute && el.getAttribute('type')) || 'text').toLowerCase();
    return inputRoles[type] || 'textbox';
  }
  if (Object.prototype.hasOwnProperty.call(implicit, tag)) return implicit[tag];
  return '';
}
function collectRoles(root, doc, implicit, inputRoles, nameMax, maxNodes) {
  const nodes = [];
  const stack = [];
  if (root && root.nodeType === 1) stack.push(root);
  else if (root && root.firstElementChild) stack.push(root.firstElementChild);
  while (stack.length && nodes.length < maxNodes) {
    const current = stack.shift();
    const role = roleOf(current, implicit, inputRoles);
    if (role) {
      const r = current.getBoundingClientRect();
      const href = current.getAttribute && current.getAttribute('href');
      nodes.push({
        role,
        name: accessibleName(current, doc, nameMax),
        tag: String(current.tagName || '').toLowerCase(),
        selector: compactCss(current),
        disabled: Boolean(current.disabled || (current.getAttribute && current.getAttribute('aria-disabled') === 'true')),
        href: href || undefined,
        headingLevel: /^H[1-6]$/.test(current.tagName) ? Number(current.tagName.slice(1)) : undefined,
        x: Math.round(r.left),
        y: Math.round(r.top),
        w: Math.round(r.width),
        h: Math.round(r.height),
      });
    }
    const kids = [];
    if (current.shadowRoot) {
      for (const child of current.shadowRoot.children || []) kids.push(child);
    }
    for (const child of current.children || []) kids.push(child);
    stack.unshift(...kids);
  }
  return { count: nodes.length, truncated: stack.length > 0, nodes };
}
    return collectRoles(root, doc, IMPLICIT, INPUT_ROLES, NAME_MAX, MAX);
  })()
