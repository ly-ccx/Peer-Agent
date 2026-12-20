const labels = {
  crashed: '进程异常退出', killed: '进程已终止', oom: '内存不足', 'launch-failed': '启动失败',
  'integrity-failure': '完整性检查失败', 'abnormal-exit': '进程异常退出', 'load-failed': '界面加载失败',
};

export function recoveryUrl(reason, time) {
  const code = Object.hasOwn(labels, reason) ? reason : 'abnormal-exit';
  const html = `<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-recovery'; base-uri 'none'; form-action 'none'">
<title>Peer Agent</title><style>
:root{--bg:#F5F5F4;--paper:#fff;--edge:rgba(15,23,42,.08);--shadow:0 1px 2px rgba(15,23,42,.04),0 8px 24px rgba(15,23,42,.06);
--title:#141413;--body:#57534E;--meta:#6B6660;--ink:#1C1917;--reverse:#FAFAF9;--hover:#292524;--soft:rgba(28,25,23,.05);
--tint:var(--soft);--over:rgba(28,25,23,.10);--focus:rgba(28,25,23,.55)}
@media(prefers-color-scheme:dark){
:root{--bg:#141416;--paper:#1C1C1F;--edge:rgba(255,255,255,.08);--shadow:0 12px 32px rgba(0,0,0,.42);
--title:#F4F4F5;--body:#B4B4BC;--meta:#9898A3;--ink:#F4F4F5;--reverse:#141416;--hover:#E4E4E7;--soft:rgba(255,255,255,.08);
--tint:rgba(255,255,255,.07);--over:rgba(255,255,255,.14);--focus:rgba(244,244,245,.65)}}
body{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--title);font-family:system-ui,sans-serif}
body:before{content:"";position:fixed;inset:0 0 auto;height:38px;-webkit-app-region:drag}
main{box-sizing:border-box;width:min(440px,calc(100vw - 48px));padding:28px;border-radius:14px;
background:var(--paper);border:1px solid var(--edge);box-shadow:var(--shadow)}
header{display:grid;place-items:center;width:36px;height:36px;background:var(--tint);border-radius:10px}
h1{margin:16px 0 0;font-size:17px;font-weight:600;line-height:1.35}
p{margin:8px 0 0;font-size:13.5px;line-height:1.6;color:var(--body)}
aside{margin-top:14px;color:var(--meta);font-size:12px;font-variant-numeric:tabular-nums}
footer{margin-top:22px;display:flex;gap:10px;flex-wrap:wrap}
button{height:34px;border-radius:8px;padding:0 14px;border:0;font:500 13px system-ui;color:var(--ink);background:var(--soft);transition:background-color .12s}
button:hover{background:var(--over)}
#retry{padding:0 16px;background:var(--ink);color:var(--reverse)}
#retry:hover{background:var(--hover)}
button:focus-visible{outline:2px solid var(--focus);outline-offset:2px}
@media(prefers-reduced-motion:reduce){button{transition:none}}
</style><main><header>
<svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">
<path d="M20 4v5h-5M4 20v-5h5M20 9a8.5 8.5 0 0 0-16 0m0 6a8.5 8.5 0 0 0 16 0"/></svg></header>
<h1>界面进程意外退出</h1>
<p>当前窗口已停止自动重试以避免循环刷新。后台正在进行的任务、对话与本地数据均未丢失，重新加载即可继续。</p>
<aside>${labels[code]} (${code})　${time.toTimeString().slice(0,8)}　详见诊断日志</aside>
<footer><button id="retry">重新加载界面</button><button id="close">关闭窗口</button></footer></main>
<script nonce="recovery">for(const button of document.querySelectorAll('button'))button.onclick=()=>window.open('about:blank?'+button.id)</script></html>`;
  return 'data:text/html;charset=utf-8,' + encodeURIComponent(html);
}
