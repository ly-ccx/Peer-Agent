(() => {
  const host = document.createElement('div');
  host.id = 'nsh-lab';
  host.style.cssText =
    'position:fixed;inset:20px;overflow:auto;white-space:pre-wrap;pointer-events:none';
  document.body.append(host);
  host.rows = Array.from({ length: 10000 }, (_, id) => {
    const text = [
      '已同步本地工作区。',
      '### 验收\n\n- 保持位置\n- 记录重连后的会话状态\n\n切换工作区时保留输入。',
      '| 模块 | 状态 |\n| --- | --- |\n| 对话 | 已同步 |',
      Array.from(
        { length: 30 },
        (_, i) => 'let value_' + i + ' = ' + id + ';',
      ).join('\n'),
      '变更审核 · 等待交付',
    ][id % 5];
    return '消息 ' + id + '   ' + text;
  });
  for (const text of host.rows.slice(-80)) {
    const row = document.createElement('p');
    row.textContent = text;
    host.append(row);
  }
  host.scrollTop = host.scrollHeight;
  return host.rows.length;
})();
