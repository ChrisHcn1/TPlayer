/*
 * 启动看门狗（纯 ES5，不使用任何 ES2015+ 语法 / 可选链 / 箭头函数）
 *
 * 为什么单独一个文件、且必须是 ES5：
 *   车机 / 老设备的 System WebView 常年不更新。若主 bundle 因语法不兼容、
 *   资源加载失败或启动期异常而没能挂载 Vue，页面只剩 body 的深色底 = 「黑屏」，
 *   用户与开发者都拿不到任何线索。本脚本以普通 <script>（非 module）在
 *   index.html 最前面加载，不依赖 Vite 产物，因此在主 bundle 完全没跑起来时
 *   仍能工作，把黑屏换成可读的诊断面板（错误堆栈 + WebView/UA + 重载按钮）。
 *
 * 判定：启动后轮询 #app 是否已有子节点；超过 BOOT_TIMEOUT_MS 仍为空则判定
 *   启动失败并显示面板。Vue 挂载成功（或之后恢复）时自动清除面板，正常路径零影响。
 *
 * 文案：所有用户可见自然语言均来自 public/locales/<lang>.json 的 boot.* 键，
 *   与前端 t() 共用同一份双语资源；若连语言资源都读不到，则只展示技术诊断
 *   信息（错误与 UA 属运行时数据，非硬编码文案），不内联任何自然语言。
 */
(function () {
  'use strict';

  var BOOT_TIMEOUT_MS = 10000;
  var POLL_INTERVAL_MS = 400;
  var PANEL_ID = 'tplayer-boot-diagnostics';

  var errors = [];
  var elapsed = 0;
  var shown = false;
  var pollTimer = null;

  function record(message) {
    if (!message) return;
    if (errors.length >= 8) return;
    errors.push(String(message).slice(0, 800));
  }

  window.addEventListener('error', function (event) {
    var detail = event && event.message ? event.message : '';
    if (event && event.filename) {
      detail += ' @ ' + event.filename + ':' + (event.lineno || 0) + ':' + (event.colno || 0);
    }
    record(detail || 'unknown script error');
  });

  // 老 WebView 可能没有 Promise / unhandledrejection，做能力判断
  if (typeof window.Promise !== 'undefined') {
    window.addEventListener('unhandledrejection', function (event) {
      var reason = event && event.reason;
      record('unhandled rejection: ' + (reason && reason.message ? reason.message : String(reason)));
    });
  }

  function langCode() {
    var lang = navigator.language || navigator.userLanguage || '';
    return /^zh/i.test(lang) ? 'zh-CN' : 'en';
  }

  function interpolate(template, params) {
    if (!params) return template;
    return String(template).replace(/\{(\w+)\}/g, function (all, name) {
      return Object.prototype.hasOwnProperty.call(params, name) ? String(params[name]) : all;
    });
  }

  function resolveKey(obj, key) {
    var parts = key.split('.');
    var cur = obj;
    for (var i = 0; i < parts.length; i++) {
      if (!cur || typeof cur !== 'object' || !(parts[i] in cur)) return null;
      cur = cur[parts[i]];
    }
    return typeof cur === 'string' ? cur : null;
  }

  function el(tag, style, text) {
    var node = document.createElement(tag);
    if (style) node.setAttribute('style', style);
    if (text != null) node.textContent = text;
    return node;
  }

  function fetchTexts(done) {
    try {
      var xhr = new XMLHttpRequest();
      xhr.open('GET', './locales/' + langCode() + '.json', true);
      xhr.onreadystatechange = function () {
        if (xhr.readyState !== 4) return;
        var data = null;
        if (xhr.status === 200 || xhr.status === 0) {
          try { data = JSON.parse(xhr.responseText); } catch (e) { data = null; }
        }
        done(data);
      };
      xhr.onerror = function () { done(null); };
      xhr.send();
    } catch (e) {
      done(null);
    }
  }

  function render(messages) {
    if (shown) return;
    var app = document.getElementById('app');
    // 竞态：判定超时后 Vue 恰好挂载成功，则不显示
    if (app && app.children.length > 0) return;
    shown = true;

    var box = document.createElement('div');
    box.id = PANEL_ID;
    box.setAttribute('role', 'alert');
    box.setAttribute(
      'style',
      'position:fixed;inset:0;z-index:2147483647;display:block;overflow:auto;' +
      'padding:24px;box-sizing:border-box;background:#0f1115;color:#e6e8eb;' +
      'font:14px/1.6 monospace,monospace;-webkit-user-select:text;user-select:text;'
    );

    function line(key, fallbackTechnical, params) {
      var text = messages ? resolveKey(messages, key) : null;
      if (text) box.appendChild(el('p', 'margin:0 0 8px;', interpolate(text, params)));
      else if (fallbackTechnical) box.appendChild(el('p', 'margin:0 0 8px;', fallbackTechnical));
    }

    line('boot.failedTitle', 'TPlayer startup diagnostic');
    line('boot.failedHint', '');

    box.appendChild(el('p', 'margin:16px 0 6px;opacity:.65;', 'User-Agent:'));
    box.appendChild(el('pre', 'margin:0 0 16px;white-space:pre-wrap;word-break:break-all;',
      navigator.userAgent || 'unknown'));

    var detailsLabel = messages ? resolveKey(messages, 'boot.details') : null;
    box.appendChild(el('p', 'margin:0 0 6px;opacity:.65;',
      detailsLabel || (errors.length ? 'Errors:' : 'No script errors captured.')));
    if (errors.length) {
      box.appendChild(el('pre',
        'margin:0 0 16px;padding:10px;background:#1b1f26;white-space:pre-wrap;word-break:break-all;',
        errors.join('\n')));
    }

    var button = el('button',
      'padding:10px 18px;border:1px solid #4a5568;border-radius:6px;' +
      'background:#22272f;color:#e6e8eb;font:14px monospace;cursor:pointer;',
      (messages && resolveKey(messages, 'boot.reload')) || 'Reload');
    button.onclick = function () { window.location.reload(); };
    box.appendChild(button);

    document.body.appendChild(box);
  }

  function onTick() {
    var app = document.getElementById('app');
    if (shown) {
      // 恢复成功后移除诊断面板，避免遮挡正常界面
      if (app && app.children.length > 0) {
        var panel = document.getElementById(PANEL_ID);
        if (panel && panel.parentNode) panel.parentNode.removeChild(panel);
        if (pollTimer) { window.clearInterval(pollTimer); pollTimer = null; }
      }
      return;
    }
    if (app && app.children.length > 0) {
      if (pollTimer) { window.clearInterval(pollTimer); pollTimer = null; }
      return;
    }
    elapsed += POLL_INTERVAL_MS;
    if (elapsed < BOOT_TIMEOUT_MS) return;
    if (pollTimer) { window.clearInterval(pollTimer); pollTimer = null; }
    fetchTexts(render);
  }

  function start() {
    pollTimer = window.setInterval(onTick, POLL_INTERVAL_MS);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', start);
  } else {
    start();
  }
})();
