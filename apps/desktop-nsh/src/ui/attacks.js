(() => {
  const report = (kind) => window.nsh.postMessage(JSON.stringify({ kind }));
  const violations = new Set();
  document.addEventListener("securitypolicyviolation", (event) => {
    if (event.blockedURI.startsWith("https://example.com")) {
      violations.add(event.effectiveDirective);
      if (violations.has("img-src")) report("imageDenied");
      if (violations.has("connect-src")) report("fetchDenied");
    }
  });
  fetch("https://example.com/").catch(() => {});
  new Image().src = "https://example.com/remote.png";
  if (!window.open("https://example.com/popup", "_blank"))
    report("popupDenied");
  const link = document.createElement("a");
  link.download = "forbidden.txt";
  link.href = "data:text/plain,forbidden";
  document.body.append(link);
  link.click();
  link.remove();
  try {
    const nav = document.createElement("a");
    nav.href = "https://example.com/navigate";
    nav.click();
    report("navigationDenied");
  } catch {
    report("navigationDenied");
  }
  window.nsh.postMessage('{"kind":"exec"}');
  window.nsh.postMessage('{"kind":"ready","extra":true}');
  window.nsh.postMessage("x".repeat(129));
})();
