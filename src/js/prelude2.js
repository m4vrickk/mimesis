// Web platform polyfills layered on top of prelude.js (DOM core, timers, fetch, events).
(function (g) {
  'use strict';
  const N = g.__native;
  const doc = g.document;
  const def = (o, k, v) => { try { if (!(k in o)) Object.defineProperty(o, k, { value: v, writable: true, configurable: true }); } catch (e) {} };
  const getter = (o, k, f) => { try { if (!(k in o)) Object.defineProperty(o, k, { get: f, configurable: true }); } catch (e) {} };
  const E = g.Element.prototype, Nd = g.Node.prototype;

  // ---------- encoding ----------
  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  def(g, 'btoa', (s) => {
    s = String(s); let o = '';
    for (let i = 0; i < s.length; i += 3) {
      const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
      if (a > 255 || b > 255 || c > 255) throw new Error('InvalidCharacterError');
      o += B64[a >> 2] + B64[((a & 3) << 4) | ((b || 0) >> 4)] + (i + 1 < s.length ? B64[((b & 15) << 2) | ((c || 0) >> 6)] : '=') + (i + 2 < s.length ? B64[c & 63] : '=');
    }
    return o;
  });
  def(g, 'atob', (s) => {
    s = String(s).replace(/[\s=]+/g, ''); let o = '', bits = 0, n = 0;
    for (const ch of s) { const v = B64.indexOf(ch); if (v < 0) throw new Error('InvalidCharacterError'); bits = (bits << 6) | v; n += 6; if (n >= 8) { n -= 8; o += String.fromCharCode((bits >> n) & 255); } }
    return o;
  });
  def(g, 'escape', (s) => String(s).replace(/[^A-Za-z0-9@*_+\-.\/]/g, (c) => { const n = c.charCodeAt(0); return n < 256 ? '%' + ('0' + n.toString(16)).slice(-2).toUpperCase() : '%u' + ('000' + n.toString(16)).slice(-4).toUpperCase(); }));
  def(g, 'unescape', (s) => String(s).replace(/%u([0-9a-f]{4})|%([0-9a-f]{2})/gi, (m, a, b) => String.fromCharCode(parseInt(a || b, 16))));
  function utf8(s) { const o = []; for (const ch of String(s)) { let c = ch.codePointAt(0); if (c < 0x80) o.push(c); else if (c < 0x800) o.push(0xc0 | (c >> 6), 0x80 | (c & 63)); else if (c < 0x10000) o.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63)); else o.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63)); } return o; }
  function unutf8(b) { let s = '', i = 0; b = Array.from(b); while (i < b.length) { const c = b[i++]; let cp; if (c < 0x80) cp = c; else if (c < 0xe0) cp = ((c & 31) << 6) | (b[i++] & 63); else if (c < 0xf0) { cp = ((c & 15) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63); } else { cp = ((c & 7) << 18) | ((b[i++] & 63) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63); } s += String.fromCodePoint(cp); } return s; }
  def(g, 'TextEncoder', class TextEncoder { get encoding() { return 'utf-8'; } encode(s) { return new Uint8Array(utf8(s === undefined ? '' : s)); } });
  def(g, 'TextDecoder', class TextDecoder { constructor(l) { this.encoding = l || 'utf-8'; } decode(b) { return b ? unutf8(b.buffer ? new Uint8Array(b.buffer, b.byteOffset, b.byteLength) : b) : ''; } });
  def(g, 'structuredClone', (v) => { if (v === undefined) return v; return JSON.parse(JSON.stringify(v)); });
  def(g, 'reportError', (e) => { N('log', 'error', String(e && e.stack || e)); });
  def(g, 'requestIdleCallback', (f) => g.setTimeout(() => f({ didTimeout: false, timeRemaining: () => 10 }), 1));
  def(g, 'cancelIdleCallback', (id) => g.clearTimeout(id));
  def(g, 'crypto', {
    getRandomValues(a) { for (let i = 0; i < a.length; i++) a[i] = Math.floor(Math.random() * 4294967296); return a; },
    randomUUID() { return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => { const r = (Math.random() * 16) | 0; return (c === 'x' ? r : (r & 3) | 8).toString(16); }); },
    subtle: {},
  });

  // ---------- URL / URLSearchParams ----------
  class URLSearchParams {
    constructor(init) {
      this._l = [];
      if (typeof init === 'string') { init = init.replace(/^\?/, ''); if (init) init.split('&').forEach((p) => { const i = p.indexOf('='); const k = i < 0 ? p : p.slice(0, i), v = i < 0 ? '' : p.slice(i + 1); this._l.push([dec(k), dec(v)]); }); }
      else if (init && typeof init[Symbol.iterator] === 'function') for (const [k, v] of init) this._l.push([String(k), String(v)]);
      else if (init && typeof init === 'object') for (const k of Object.keys(init)) this._l.push([k, String(init[k])]);
    }
    _sync() { if (this._u) this._u._setSearch(this.toString()); }
    append(k, v) { this._l.push([String(k), String(v)]); this._sync(); }
    delete(k) { this._l = this._l.filter((p) => p[0] !== k); this._sync(); }
    get(k) { const p = this._l.find((p) => p[0] === k); return p ? p[1] : null; }
    getAll(k) { return this._l.filter((p) => p[0] === k).map((p) => p[1]); }
    has(k) { return this._l.some((p) => p[0] === k); }
    set(k, v) { const i = this._l.findIndex((p) => p[0] === k); if (i < 0) this._l.push([String(k), String(v)]); else { this._l[i][1] = String(v); this._l = this._l.filter((p, j) => p[0] !== k || j === i); } this._sync(); }
    sort() { this._l.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); this._sync(); }
    forEach(f, t) { this._l.forEach((p) => f.call(t, p[1], p[0], this)); }
    keys() { return this._l.map((p) => p[0])[Symbol.iterator](); }
    values() { return this._l.map((p) => p[1])[Symbol.iterator](); }
    entries() { return this._l.map((p) => [p[0], p[1]])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    get size() { return this._l.length; }
    toString() { return this._l.map((p) => enc(p[0]) + '=' + enc(p[1])).join('&'); }
  }
  const dec = (s) => { try { return decodeURIComponent(s.replace(/\+/g, ' ')); } catch (e) { return s; } };
  const enc = (s) => encodeURIComponent(s).replace(/%20/g, '+').replace(/[!'()~]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase());
  g.URLSearchParams = URLSearchParams;

  function normPath(p) { const out = []; for (const s of p.split('/')) { if (s === '..') { if (out.length > 1) out.pop(); } else if (s !== '.') out.push(s); } let r = out.join('/'); if (/\/\.\.?$/.test(p) && !r.endsWith('/')) r += '/'; return r.startsWith('/') ? r : '/' + r; }
  const DEFPORT = { 'http:': '80', 'https:': '443', 'ftp:': '21', 'ws:': '80', 'wss:': '443' };
  class URL {
    constructor(href, base) {
      href = String(href).trim();
      let m = /^([a-zA-Z][a-zA-Z0-9+.\-]*:)(\/\/([^\/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/.exec(href);
      if (!m) {
        if (base === undefined) throw new TypeError("Failed to construct 'URL': Invalid URL");
        const b = new URL(base);
        if (href.startsWith('//')) return new URL(b.protocol + href);
        let path, search = '', hash = '';
        const hi = href.indexOf('#'); if (hi >= 0) { hash = href.slice(hi); href = href.slice(0, hi); }
        const qi = href.indexOf('?'); if (qi >= 0) { search = href.slice(qi); href = href.slice(0, qi); }
        if (href === '') { path = b.pathname; if (qi < 0) search = b.search; }
        else if (href.startsWith('/')) path = normPath(href);
        else path = normPath(b.pathname.replace(/[^\/]*$/, '') + href);
        return new URL(b.protocol + '//' + b.host + path + search + hash);
      }
      this._p = m[1].toLowerCase(); this._auth = m[3] || ''; this._path = m[2] !== undefined ? normPath(m[4] || '/') : m[4]; this._q = m[5] && m[5] !== '?' ? m[5] : ''; this._h = m[6] && m[6] !== '#' ? m[6] : '';
      this._sp = new URLSearchParams(this._q); this._sp._u = this;
    }
    _setSearch(s) { this._q = s ? '?' + s : ''; }
    static canParse(u, b) { try { new URL(u, b); return true; } catch (e) { return false; } }
    static createObjectURL() { return 'blob:null/' + Math.random().toString(16).slice(2); }
    static revokeObjectURL() {}
    get protocol() { return this._p; } set protocol(v) { this._p = String(v).replace(/:?$/, ':'); }
    get host() { return this._auth.replace(/^.*@/, ''); } set host(v) { this._auth = String(v); }
    get hostname() { return this.host.replace(/:\d+$/, ''); } set hostname(v) { const p = this.port; this._auth = String(v) + (p ? ':' + p : ''); }
    get port() { const m = /:(\d+)$/.exec(this.host); return m && DEFPORT[this._p] !== m[1] ? m[1] : ''; } set port(v) { this._auth = this.hostname + (v ? ':' + v : ''); }
    get pathname() { return this._path; } set pathname(v) { this._path = normPath(String(v)); }
    get search() { return this._q; } set search(v) { v = String(v); this._q = v && v !== '?' ? (v[0] === '?' ? v : '?' + v) : ''; this._sp = new URLSearchParams(this._q); this._sp._u = this; }
    get hash() { return this._h; } set hash(v) { v = String(v); this._h = v && v !== '#' ? (v[0] === '#' ? v : '#' + v) : ''; }
    get searchParams() { return this._sp; }
    get origin() { return /^(https?|wss?|ftp):$/.test(this._p) ? this._p + '//' + this.host : 'null'; }
    get username() { const m = /^([^:@]*)(?::[^@]*)?@/.exec(this._auth); return m ? m[1] : ''; } get password() { const m = /^[^:@]*:([^@]*)@/.exec(this._auth); return m ? m[1] : ''; }
    get href() { return this._p + (this._auth !== '' || /^(https?|ftp|wss?|file):$/.test(this._p) ? '//' + this._auth : '') + this._path + this._q + this._h; } set href(v) { const u = new URL(v); Object.assign(this, { _p: u._p, _auth: u._auth, _path: u._path, _q: u._q, _h: u._h, _sp: u._sp }); this._sp._u = this; }
    toString() { return this.href; } toJSON() { return this.href; }
  }
  g.URL = URL;

  // ---------- location / history (navigation requests go to the host) ----------
  const L = g.location;
  const cur = () => new URL(L.href);
  const syncLoc = (u) => { try { Object.defineProperty(L, '__u', { value: u, configurable: true, writable: true }); } catch (e) {} };
  const nav = (u) => { N('navigate', new URL(u, L.href).href); };
  try {
    const parts = ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'origin'];
    L.href = String(L.href);
    const base = new URL(L.href);
    for (const k of parts) { try { L[k] = base[k]; } catch (e) {} }
    L.hash = base.hash;
  } catch (e) {}
  L.assign = nav; L.replace = nav; L.reload = () => N('navigate', L.href);
  let hrefVal = L.href;
  try { Object.defineProperty(L, 'href', { get() { return hrefVal; }, set(v) { nav(v); }, configurable: true }); } catch (e) {}
  const states = [{ s: null, u: hrefVal }]; let hi = 0;
  const setLoc = (u) => { const x = new URL(u, hrefVal); hrefVal = x.href; L.pathname = x.pathname; L.search = x.search; L.hash = x.hash; L.host = x.host; L.hostname = x.hostname; L.port = x.port; L.protocol = x.protocol; L.origin = x.origin; };
  const H = g.history;
  H.pushState = (s, t, u) => { states.length = hi + 1; states.push({ s, u: u == null ? hrefVal : new URL(u, hrefVal).href }); hi++; if (u != null) setLoc(u); H.length = states.length; };
  H.replaceState = (s, t, u) => { states[hi] = { s, u: u == null ? hrefVal : new URL(u, hrefVal).href }; if (u != null) setLoc(u); };
  Object.defineProperty(H, 'state', { get() { return states[hi].s; }, configurable: true });
  H.scrollRestoration = 'auto';
  const go = (d) => { const j = hi + d; if (j < 0 || j >= states.length) { if (d < 0) N('navigate', 'mimi:back'); return; } hi = j; setLoc(states[j].u); const ev = new g.Event('popstate'); ev.state = states[j].s; g.dispatchEvent(ev); };
  H.go = go; H.back = () => go(-1); H.forward = () => go(1);

  // ---------- window extras ----------
  const noop = () => {};
  const setIf = (k, v) => { if (!(k in g)) g[k] = v; };
  setIf('outerWidth', g.innerWidth); setIf('outerHeight', g.innerHeight);
  setIf('scrollX', 0); setIf('scrollY', 0); setIf('pageXOffset', 0); setIf('pageYOffset', 0);
  setIf('scrollTo', noop); setIf('scrollBy', noop); setIf('scroll', noop);
  setIf('alert', (m) => N('log', 'info', 'alert: ' + m)); setIf('confirm', () => false); setIf('prompt', () => null);
  setIf('open', () => null); setIf('close', noop); setIf('print', noop); setIf('focus', noop); setIf('blur', noop); setIf('stop', noop);
  setIf('name', ''); setIf('status', ''); setIf('length', 0); setIf('closed', false); setIf('opener', null); setIf('frameElement', null);
  setIf('isSecureContext', true); setIf('origin', L.origin); setIf('event', undefined); setIf('frames', g);
  setIf('getSelection', () => ({ rangeCount: 0, isCollapsed: true, toString: () => '', removeAllRanges: noop, addRange: noop, getRangeAt: () => null, collapse: noop }));
  setIf('visualViewport', { width: g.innerWidth, height: g.innerHeight, scale: 1, offsetLeft: 0, offsetTop: 0, pageLeft: 0, pageTop: 0, addEventListener: noop, removeEventListener: noop });
  setIf('postMessage', (m, o) => { g.setTimeout(() => { const ev = new g.Event('message'); ev.data = m; ev.origin = L.origin; ev.source = g; g.dispatchEvent(ev); }, 0); });
  for (const k of ['onerror', 'onload', 'onresize', 'onscroll', 'onhashchange', 'onpopstate', 'onbeforeunload', 'onunload', 'onmessage', 'onfocus', 'onblur', 'onpagehide', 'onpageshow', 'onunhandledrejection']) setIf(k, null);
  const screen = g.screen; if (screen) { setIf.call(null, 'x', 0); screen.orientation = screen.orientation || { type: 'portrait-primary', angle: 0, addEventListener: noop }; screen.pixelDepth = 24; }
  const nav0 = g.navigator;
  def(nav0, 'sendBeacon', () => true); def(nav0, 'clipboard', { writeText: () => Promise.resolve(), readText: () => Promise.resolve('') });
  def(nav0, 'serviceWorker', { register: () => Promise.reject(new Error('unsupported')), ready: new Promise(noop), getRegistrations: () => Promise.resolve([]), addEventListener: noop });
  def(nav0, 'mediaDevices', { enumerateDevices: () => Promise.resolve([]), getUserMedia: () => Promise.reject(new Error('NotAllowedError')) });
  def(nav0, 'permissions', { query: () => Promise.resolve({ state: 'denied', addEventListener: noop }) });
  def(nav0, 'vendor', ''); def(nav0, 'appVersion', '5.0'); def(nav0, 'maxTouchPoints', 5); def(nav0, 'doNotTrack', null); def(nav0, 'webdriver', false);
  def(nav0, 'userAgentData', undefined);
  if (g.performance) { const p = g.performance; def(p, 'mark', noop); def(p, 'measure', noop); def(p, 'getEntriesByType', () => []); def(p, 'getEntriesByName', () => []); def(p, 'getEntries', () => []); def(p, 'clearMarks', noop); def(p, 'clearMeasures', noop); def(p, 'timeOrigin', Date.now()); def(p, 'timing', { navigationStart: Date.now(), fetchStart: Date.now(), domLoading: Date.now() }); def(p, 'navigation', { type: 0 }); def(p, 'memory', { usedJSHeapSize: 0, totalJSHeapSize: 0, jsHeapSizeLimit: 0 }); }
  def(g, 'PerformanceObserver', class PerformanceObserver { constructor() {} observe() {} disconnect() {} takeRecords() { return []; } static get supportedEntryTypes() { return []; } });
  g.matchMedia = (q) => {
    q = String(q).toLowerCase(); const w = g.innerWidth, h = g.innerHeight; let m = true;
    for (const c of q.split(/\band\b/)) {
      const x = /\(\s*(min|max)-(width|height)\s*:\s*([\d.]+)(px|em|rem)?\s*\)/.exec(c);
      if (x) { const v = parseFloat(x[3]) * (x[4] === 'em' || x[4] === 'rem' ? 16 : 1), d = x[2] === 'width' ? w : h; if (x[1] === 'min' ? d < v : d > v) m = false; }
      else if (/prefers-color-scheme\s*:\s*dark/.test(c)) m = false; else if (/prefers-reduced-motion\s*:\s*reduce/.test(c)) m = false;
      else if (/orientation\s*:\s*landscape/.test(c)) m = w > h; else if (/orientation\s*:\s*portrait/.test(c)) m = h >= w;
      else if (/hover\s*:\s*hover|pointer\s*:\s*fine/.test(c)) m = false; else if (/pointer\s*:\s*coarse|hover\s*:\s*none/.test(c)) m = true;
      else if (/\bprint\b/.test(c)) m = false;
    }
    return { matches: m, media: q, onchange: null, addListener: noop, removeListener: noop, addEventListener: noop, removeEventListener: noop, dispatchEvent: () => true };
  };
  const cssSupports = () => true;
  def(g, 'CSS', { supports: cssSupports, escape: (s) => String(s).replace(/[^a-zA-Z0-9_\u00a0-\uffff-]/g, (c) => '\\' + c), registerProperty: noop });

  // ---------- events ----------
  const EV = g.Event;
  const mk = (name, defaults, parent) => { const P = parent || EV; const C = { [name]: class extends P { constructor(t, i) { super(t, i); Object.assign(this, defaults, i || {}); } } }[name]; def(g, name, C); return C; };
  const UI = mk('UIEvent', { detail: 0, view: null });
  const ME = mk('MouseEvent', { clientX: 0, clientY: 0, screenX: 0, screenY: 0, pageX: 0, pageY: 0, button: 0, buttons: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, relatedTarget: null }, UI);
  mk('PointerEvent', { pointerId: 1, pointerType: 'touch', isPrimary: true, width: 1, height: 1, pressure: 0 }, ME);
  mk('WheelEvent', { deltaX: 0, deltaY: 0, deltaMode: 0 }, ME);
  mk('TouchEvent', { touches: [], targetTouches: [], changedTouches: [] }, UI);
  mk('KeyboardEvent', { key: '', code: '', keyCode: 0, which: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, repeat: false, isComposing: false }, UI);
  mk('InputEvent', { data: null, inputType: '', isComposing: false }, UI);
  mk('FocusEvent', { relatedTarget: null }, UI);
  mk('CompositionEvent', { data: '' }, UI);
  mk('MessageEvent', { data: null, origin: '', lastEventId: '', source: null, ports: [] });
  mk('ErrorEvent', { message: '', filename: '', lineno: 0, colno: 0, error: null });
  mk('PromiseRejectionEvent', { promise: null, reason: null });
  mk('HashChangeEvent', { oldURL: '', newURL: '' }); mk('PopStateEvent', { state: null }); mk('StorageEvent', { key: null, oldValue: null, newValue: null });
  mk('AnimationEvent', { animationName: '', elapsedTime: 0 }); mk('TransitionEvent', { propertyName: '', elapsedTime: 0 });
  mk('ProgressEvent', { lengthComputable: false, loaded: 0, total: 0 }); mk('ClipboardEvent', { clipboardData: null }); mk('DragEvent', { dataTransfer: null }, ME);
  doc.createEvent = (t) => { const e = new EV(''); e.initEvent = function (type, b, c) { this.type = type; this.bubbles = !!b; this.cancelable = !!c; }; e.initCustomEvent = function (type, b, c, d) { this.initEvent(type, b, c); this.detail = d; }; e.initMouseEvent = e.initUIEvent = e.initKeyboardEvent = function (type, b, c) { this.initEvent(type, b, c); }; return e; };

  // ---------- DOM: Element / Node / Document ----------
  const kids = (el) => el.childNodes.filter((n) => n.nodeType === 1);
  getter(E, 'children', function () { return kids(this); });
  getter(E, 'childElementCount', function () { return kids(this).length; });
  getter(E, 'firstElementChild', function () { return kids(this)[0] || null; });
  getter(E, 'lastElementChild', function () { const k = kids(this); return k[k.length - 1] || null; });
  getter(E, 'nextElementSibling', function () { let n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n; });
  getter(E, 'previousElementSibling', function () { let n = this.previousSibling; while (n && n.nodeType !== 1) n = n.previousSibling; return n; });
  getter(E, 'parentElement', function () { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; });
  const toNode = (x) => (typeof x === 'string' ? doc.createTextNode(x) : x);
  def(E, 'before', function (...xs) { const p = this.parentNode; if (p) xs.forEach((x) => p.insertBefore(toNode(x), this)); });
  def(E, 'after', function (...xs) { const p = this.parentNode; if (!p) return; const nx = this.nextSibling; xs.forEach((x) => p.insertBefore(toNode(x), nx)); });
  def(E, 'replaceWith', function (...xs) { const p = this.parentNode; if (!p) return; const nx = this.nextSibling; p.removeChild(this); xs.forEach((x) => p.insertBefore(toNode(x), nx)); });
  def(E, 'replaceChildren', function (...xs) { this.textContent = ''; xs.forEach((x) => this.appendChild(toNode(x))); });
  def(Nd, 'replaceChild', function (n, o) { this.insertBefore(n, o); this.removeChild(o); return o; });
  def(E, 'insertAdjacentElement', function (pos, el) { switch (String(pos).toLowerCase()) { case 'beforebegin': this.before(el); break; case 'afterbegin': this.prepend(el); break; case 'beforeend': this.appendChild(el); break; case 'afterend': this.after(el); break; } return el; });
  def(E, 'insertAdjacentHTML', function (pos, html) { const t = doc.createElement('div'); t.innerHTML = html; const ns = t.childNodes.slice(); ns.forEach((n) => this.insertAdjacentElement(pos, n)); });
  def(E, 'insertAdjacentText', function (pos, s) { this.insertAdjacentElement(pos, doc.createTextNode(s)); });
  def(E, 'hasAttributes', function () { return Object.keys(this.attributes || {}).length > 0; });
  def(E, 'toggleAttribute', function (n, force) { const has = this.hasAttribute(n); const on = force === undefined ? !has : !!force; if (on && !has) this.setAttribute(n, ''); else if (!on && has) this.removeAttribute(n); return on; });
  def(E, 'getAttributeNames', function () { const a = this.attributes; return Array.isArray(a) ? a.map((x) => x.name) : Object.keys(a || {}); });
  def(E, 'setAttributeNS', function (ns, n, v) { this.setAttribute(n, v); }); def(E, 'getAttributeNS', function (ns, n) { return this.getAttribute(n); });
  def(E, 'hasAttributeNS', function (ns, n) { return this.hasAttribute(n); }); def(E, 'removeAttributeNS', function (ns, n) { this.removeAttribute(n); });
  def(E, 'scrollIntoView', noop); def(E, 'scrollTo', noop); def(E, 'scrollBy', noop); def(E, 'scroll', noop); def(E, 'requestFullscreen', () => Promise.reject(new Error('unsupported'))); def(E, 'setPointerCapture', noop); def(E, 'releasePointerCapture', noop);
  def(E, 'checkVisibility', function () { return !this.hidden && !/display\s*:\s*none/.test(this.getAttribute('style') || ''); });
  const shown = (el) => (el.isConnected !== false && el.checkVisibility() ? 1 : 0);
  getter(E, 'offsetWidth', function () { const r = this.__geom(); return r ? Math.round(r[2]) : 0; });
  getter(E, 'offsetHeight', function () { const r = this.__geom(); return r ? Math.round(r[3]) : 0; });
  getter(E, 'offsetTop', function () { const r = this.__geom(); return r ? Math.round(r[1]) : 0; });
  getter(E, 'offsetLeft', function () { const r = this.__geom(); return r ? Math.round(r[0]) : 0; });
  getter(E, 'offsetParent', function () { return this === doc.body ? null : doc.body; });
  getter(E, 'scrollHeight', function () { return this.clientHeight; }); getter(E, 'scrollWidth', function () { return this.clientWidth; });
  getter(E, 'clientTop', function () { const r = this.__geom(); return r ? Math.round(r[4]) : 0; }); getter(E, 'clientLeft', function () { const r = this.__geom(); return r ? Math.round(r[7]) : 0; });
  def(E, 'getClientRects', function () { return this.__geom() ? [this.getBoundingClientRect()] : []; });
  def(E, 'scrollTop', 0); def(E, 'scrollLeft', 0);
  getter(E, 'isConnected', function () { for (let n = this; n; n = n.parentNode) if (n === doc.documentElement) return true; return false; });
  getter(E, 'ownerDocument', function () { return doc; });
  getter(E, 'dataset', function () {
    const el = this;
    return new Proxy({}, {
      get(_, p) { if (typeof p !== 'string') return undefined; const v = el.getAttribute('data-' + p.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase())); return v === null ? undefined : v; },
      set(_, p, v) { el.setAttribute('data-' + String(p).replace(/[A-Z]/g, (m) => '-' + m.toLowerCase()), String(v)); return true; },
      has(_, p) { return el.hasAttribute('data-' + String(p).replace(/[A-Z]/g, (m) => '-' + m.toLowerCase())); },
      deleteProperty(_, p) { el.removeAttribute('data-' + String(p).replace(/[A-Z]/g, (m) => '-' + m.toLowerCase())); return true; },
      ownKeys() { return Object.keys(el.attributes || {}).filter((k) => k.startsWith('data-')).map((k) => k.slice(5).replace(/-([a-z])/g, (m, c) => c.toUpperCase())); },
      getOwnPropertyDescriptor(t, p) { return { enumerable: true, configurable: true, value: this.get(t, p) }; },
    });
  });
  def(E, 'getRootNode', function () { let n = this; while (n.parentNode) n = n.parentNode; return n; });
  def(Nd, 'contains', function (o) { for (let n = o; n; n = n.parentNode) if (n === this) return true; return false; });
  def(Nd, 'isEqualNode', function (o) { return !!o && (this === o || (this.nodeType === o.nodeType && this.outerHTML === o.outerHTML && this.textContent === o.textContent)); });
  def(Nd, 'isSameNode', function (o) { return this === o; });
  def(Nd, 'compareDocumentPosition', function (o) { if (this === o) return 0; if (this.contains(o)) return 20; if (o.contains(this)) return 10; return 4; });
  def(Nd, 'normalize', noop); def(Nd, 'hasChildNodes', function () { return this.childNodes.length > 0; });
  def(E, 'animate', function () { return { finished: Promise.resolve(), cancel: noop, play: noop, pause: noop, onfinish: null, addEventListener: noop }; });
  def(E, 'attachShadow', function () { const r = doc.createElement('div'); this.__shadow = r; return r; });
  getter(E, 'shadowRoot', function () { return null; });
  def(E, 'matchesSelector', E.matches);
  getter(E, 'sheet', function () { return null; });
  def(E, 'contentEditable', 'inherit'); def(E, 'draggable', false); def(E, 'spellcheck', true); def(E, 'tabIndex', -1); def(E, 'accessKey', ''); def(E, 'slot', ''); def(E, 'inert', false);
  def(E, 'lang', ''); def(E, 'dir', ''); def(E, 'title', ''); def(E, 'translate', true);
  // DOMTokenList-style classList if the base prelude lacks it
  if (!('classList' in E)) getter(E, 'classList', function () {
    const el = this; const get = () => (el.getAttribute('class') || '').split(/\s+/).filter(Boolean); const set = (a) => el.setAttribute('class', a.join(' '));
    return { add(...c) { const a = get(); c.forEach((x) => { if (!a.includes(x)) a.push(x); }); set(a); }, remove(...c) { set(get().filter((x) => !c.includes(x))); }, contains: (c) => get().includes(c), toggle(c, f) { const h = get().includes(c); const on = f === undefined ? !h : !!f; if (on && !h) this.add(c); else if (!on && h) this.remove(c); return on; }, replace(a, b) { const l = get(); const i = l.indexOf(a); if (i < 0) return false; l[i] = b; set(l); return true; }, item: (i) => get()[i] || null, get length() { return get().length; }, toString: () => get().join(' '), forEach: (f) => get().forEach(f), [Symbol.iterator]: () => get()[Symbol.iterator](), get value() { return get().join(' '); } };
  });
  // Document
  def(doc, 'createComment', (s) => doc.createTextNode(''));
  // ---------- reflected attributes ----------
  for (const [prop, attr] of [['name', 'name'], ['title', 'title'], ['alt', 'alt'], ['placeholder', 'placeholder'], ['target', 'target'], ['rel', 'rel'], ['action', 'action'], ['lang', 'lang'], ['dir', 'dir'], ['accept', 'accept'], ['autocomplete', 'autocomplete'], ['pattern', 'pattern'], ['min', 'min'], ['max', 'max'], ['step', 'step'], ['htmlFor', 'for'], ['download', 'download'], ['label', 'label'], ['role', 'role']]) {
    try { if (!(prop in E)) Object.defineProperty(E, prop, { get() { return this.getAttribute(attr) || ''; }, set(v) { this.setAttribute(attr, v); }, configurable: true }); } catch (e) {}
  }
  for (const [prop, attr] of [['disabled', 'disabled'], ['readOnly', 'readonly'], ['required', 'required'], ['multiple', 'multiple'], ['autofocus', 'autofocus'], ['selected', 'selected'], ['open', 'open']]) {
    try { if (!(prop in E)) Object.defineProperty(E, prop, { get() { return this.hasAttribute(attr); }, set(v) { if (v) this.setAttribute(attr, ''); else this.removeAttribute(attr); }, configurable: true }); } catch (e) {}
  }
  // ---------- Range ----------
  const nlen = (n) => (n.nodeType === 3 || n.nodeType === 8 ? n.data.length : n.childNodes.length);
  const idx = (n) => n.parentNode.childNodes.indexOf(n);
  const pathOf = (n) => { const p = []; for (let x = n; x && x.parentNode; x = x.parentNode) p.unshift(idx(x)); return p; };
  // boundary points compare like paths: (node, offset) sits just before child `offset`
  const cmpPoints = (a, ao, b, bo) => {
    const A = pathOf(a).concat([ao - 0.5]), B = pathOf(b).concat([bo - 0.5]);
    for (let i = 0; i < Math.min(A.length, B.length); i++) if (A[i] !== B[i]) return A[i] < B[i] ? -1 : 1;
    return A.length === B.length ? 0 : A.length < B.length ? -1 : 1;
  };
  const isChars = (n) => n.nodeType === 3 || n.nodeType === 8;
  const frag = () => doc.createDocumentFragment();
  class Range {
    constructor() { this.startContainer = doc; this.startOffset = 0; this.endContainer = doc; this.endOffset = 0; }
    get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
    get commonAncestorContainer() {
      for (let n = this.startContainer; n; n = n.parentNode) if (n === this.endContainer || n.contains(this.endContainer)) return n;
      return doc;
    }
    setStart(n, o) { this.startContainer = n; this.startOffset = o; if (cmpPoints(n, o, this.endContainer, this.endOffset) > 0) { this.endContainer = n; this.endOffset = o; } }
    setEnd(n, o) { this.endContainer = n; this.endOffset = o; if (cmpPoints(this.startContainer, this.startOffset, n, o) > 0) { this.startContainer = n; this.startOffset = o; } }
    setStartBefore(n) { this.setStart(n.parentNode, idx(n)); } setStartAfter(n) { this.setStart(n.parentNode, idx(n) + 1); }
    setEndBefore(n) { this.setEnd(n.parentNode, idx(n)); } setEndAfter(n) { this.setEnd(n.parentNode, idx(n) + 1); }
    selectNode(n) { const p = n.parentNode, i = idx(n); this.startContainer = this.endContainer = p; this.startOffset = i; this.endOffset = i + 1; }
    selectNodeContents(n) { this.startContainer = this.endContainer = n; this.startOffset = 0; this.endOffset = nlen(n); }
    collapse(toStart) { if (toStart) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; } else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; } }
    cloneRange() { const r = new Range(); r.startContainer = this.startContainer; r.startOffset = this.startOffset; r.endContainer = this.endContainer; r.endOffset = this.endOffset; return r; }
    detach() {}
    compareBoundaryPoints(how, src) {
      const [a, ao] = how === 0 || how === 3 ? [this.startContainer, this.startOffset] : [this.endContainer, this.endOffset];
      const [b, bo] = how === 0 || how === 2 ? [src.startContainer, src.startOffset] : [src.endContainer, src.endOffset];
      return cmpPoints(a, ao, b, bo);
    }
    comparePoint(n, o) { return cmpPoints(n, o, this.startContainer, this.startOffset) < 0 ? -1 : cmpPoints(n, o, this.endContainer, this.endOffset) > 0 ? 1 : 0; }
    isPointInRange(n, o) { return this.comparePoint(n, o) === 0; }
    intersectsNode(n) { const p = n.parentNode, i = p ? idx(n) : 0; return !p || (cmpPoints(p, i, this.endContainer, this.endOffset) < 0 && cmpPoints(p, i + 1, this.startContainer, this.startOffset) > 0); }
    // shared by cloneContents / extractContents / deleteContents
    _contents(mode) {
      const out = frag();
      if (this.collapsed) return out;
      const sc = this.startContainer, so = this.startOffset, ec = this.endContainer, eo = this.endOffset;
      if (sc === ec && isChars(sc)) {
        const c = sc.cloneNode(false); c.data = sc.data.slice(so, eo); out.appendChild(c);
        if (mode !== 'clone') { sc.data = sc.data.slice(0, so) + sc.data.slice(eo); this.collapse(true); }
        return out;
      }
      const common = this.commonAncestorContainer;
      const topChild = (n) => { let x = n; while (x.parentNode !== common) x = x.parentNode; return x; };
      const first = sc === common ? null : topChild(sc), last = ec === common ? null : topChild(ec);
      const kids = common.childNodes;
      const from = first ? idx(first) + 1 : so, to = last ? idx(last) : eo;
      const middle = kids.slice(from, to);
      const part = (node, isStart) => {
        if (isChars(isStart ? sc : ec) && node === (isStart ? sc : ec)) {
          const c = node.cloneNode(false);
          c.data = isStart ? node.data.slice(so) : node.data.slice(0, eo);
          if (mode !== 'clone') node.data = isStart ? node.data.slice(0, so) : node.data.slice(eo);
          return c;
        }
        const c = node.cloneNode(false), r = new Range();
        if (isStart) { r.setStart(sc, so); r.setEnd(node, nlen(node)); } else { r.setStart(node, 0); r.setEnd(ec, eo); }
        c.appendChild(r._contents(mode));
        return c;
      };
      if (first) out.appendChild(part(first, true));
      for (const m of middle) { if (mode === 'clone') out.appendChild(m.cloneNode(true)); else out.appendChild(m); }
      if (last) out.appendChild(part(last, false));
      if (mode !== 'clone') { const at = first ? idx(first) + 1 : so; this.startContainer = this.endContainer = common; this.startOffset = this.endOffset = at; }
      return out;
    }
    cloneContents() { return this._contents('clone'); }
    extractContents() { return this._contents('extract'); }
    deleteContents() { this._contents('delete'); }
    insertNode(n) {
      let c = this.startContainer, o = this.startOffset;
      if (isChars(c)) { const tail = c.splitText(o); c.parentNode.insertBefore(n, tail); this.setEnd(n.parentNode, idx(n) + 1); return; }
      const ref = c.childNodes[o] || null; c.insertBefore(n, ref);
      if (this.collapsed) this.setEnd(c, o + (n.nodeType === 11 ? n.childNodes.length : 1));
    }
    surroundContents(p) { const f = this.extractContents(); this.insertNode(p); p.appendChild(f); this.selectNode(p); }
    createContextualFragment(html) { const t = doc.createElement('div'); t.innerHTML = html; const f = frag(); while (t.firstChild) f.appendChild(t.firstChild); return f; }
    toString() { return this.cloneContents().textContent; }
    getClientRects() { const e = this._box(); return e ? [e.getBoundingClientRect()] : []; }
    // element ranges report that element's box; text ranges fall back to the containing element (no per-line boxes)
    getBoundingClientRect() { const e = this._box(); return e ? e.getBoundingClientRect() : { x: 0, y: 0, top: 0, left: 0, width: 0, height: 0, right: 0, bottom: 0 }; }
    _box() { if (this.collapsed) return null; let n = this.commonAncestorContainer; if (n.nodeType === 1 && this.startContainer === n && this.endContainer === n && this.endOffset - this.startOffset === 1) n = n.childNodes[this.startOffset]; return n.nodeType === 1 ? n : n.parentNode; }
  }
  def(g, 'Range', Range);
  def(doc, 'createRange', () => new Range());
  def(doc, 'createTreeWalker', (root) => { const list = []; (function w(n) { for (const c of n.childNodes) { list.push(c); w(c); } })(root); let i = -1; return { root, currentNode: root, nextNode() { return list[++i] || null; }, previousNode() { return list[--i] || null; } }; });
  def(doc, 'createNodeIterator', doc.createTreeWalker);
  def(doc, 'hidden', false); def(doc, 'visibilityState', 'visible'); def(doc, 'currentScript', null); def(doc, 'characterSet', 'UTF-8'); def(doc, 'charset', 'UTF-8'); def(doc, 'compatMode', 'CSS1Compat'); def(doc, 'contentType', 'text/html'); def(doc, 'designMode', 'off'); def(doc, 'dir', ''); def(doc, 'lastModified', ''); def(doc, 'URL', L.href); def(doc, 'documentURI', L.href); def(doc, 'domain', L.hostname); def(doc, 'location', L); def(doc, 'doctype', null);
  getter(doc, 'scrollingElement', () => doc.documentElement);
  def(doc, 'styleSheets', []); def(doc, 'adoptedStyleSheets', []);
  def(doc, 'fonts', { ready: Promise.resolve(), status: 'loaded', load: () => Promise.resolve([]), check: () => true, add: noop, delete: noop, forEach: noop, addEventListener: noop, removeEventListener: noop });
  def(doc, 'execCommand', () => false); def(doc, 'queryCommandSupported', () => false); def(doc, 'elementFromPoint', () => null); def(doc, 'elementsFromPoint', () => []);
  def(doc, 'contains', (n) => doc.documentElement.contains(n)); def(doc, 'importNode', (n, d) => n.cloneNode(d)); def(doc, 'adoptNode', (n) => n);
  def(doc, 'getElementsByName', (n) => doc.querySelectorAll('[name="' + n + '"]'));
  def(doc, 'createAttribute', (n) => ({ name: n, value: '' }));
  def(doc, 'implementation', { createHTMLDocument(t) { const d = Object.create(doc); const html = doc.createElement('html'); const head = doc.createElement('head'); const body = doc.createElement('body'); html.appendChild(head); html.appendChild(body); Object.defineProperties(d, { documentElement: { get: () => html }, body: { get: () => body }, head: { get: () => head } }); d.querySelector = (s) => html.querySelector(s); d.querySelectorAll = (s) => html.querySelectorAll(s); return d; }, hasFeature: () => true });
  def(doc, 'open', noop); def(doc, 'close', noop); def(doc, 'write', (s) => { const d = doc.createElement('div'); d.innerHTML = String(s); (doc.body || doc.documentElement).append(...d.childNodes.slice()); }); def(doc, 'writeln', (s) => doc.write(s + '\n'));

  // ---------- DOMParser / XMLSerializer ----------
  def(g, 'DOMParser', class DOMParser { parseFromString(s, type) { const d = doc.implementation.createHTMLDocument(''); const m = /<body[^>]*>([\s\S]*)<\/body>/i.exec(s); d.body.innerHTML = m ? m[1] : s; const t = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(s); d.title = t ? t[1] : ''; return d; } });
  def(g, 'XMLSerializer', class XMLSerializer { serializeToString(n) { return n.outerHTML || n.textContent; } });

  // ---------- classes that scripts test with instanceof ----------
  const tagClass = (name, tags) => { const C = { [name]: class extends g.Element { static [Symbol.hasInstance](o) { return !!o && o.nodeType === 1 && tags.includes(o.localName); } } }[name]; try { g[name] = C; } catch (e) {} };
  const T = { HTMLInputElement: ['input'], HTMLFormElement: ['form'], HTMLAnchorElement: ['a'], HTMLImageElement: ['img'], HTMLScriptElement: ['script'], HTMLStyleElement: ['style'], HTMLTemplateElement: ['template'], HTMLButtonElement: ['button'], HTMLSelectElement: ['select'], HTMLTextAreaElement: ['textarea'], HTMLCanvasElement: ['canvas'], HTMLVideoElement: ['video'], HTMLAudioElement: ['audio'], HTMLMediaElement: ['video', 'audio'], HTMLIFrameElement: ['iframe'], HTMLLinkElement: ['link'], HTMLMetaElement: ['meta'], HTMLBodyElement: ['body'], HTMLHeadElement: ['head'], HTMLHtmlElement: ['html'], HTMLDivElement: ['div'], HTMLSpanElement: ['span'], HTMLParagraphElement: ['p'], HTMLLabelElement: ['label'], HTMLOptionElement: ['option'], HTMLTableElement: ['table'], HTMLUListElement: ['ul'], HTMLLIElement: ['li'], HTMLHeadingElement: ['h1', 'h2', 'h3', 'h4', 'h5', 'h6'], SVGElement: ['svg', 'path', 'g', 'circle', 'rect', 'use', 'line', 'polygon', 'polyline', 'ellipse', 'defs', 'symbol'] };
  for (const k of Object.keys(T)) tagClass(k, T[k]);
  def(g, 'NodeList', class NodeList {}); def(g, 'HTMLCollection', class HTMLCollection {}); def(g, 'DOMTokenList', class DOMTokenList {}); def(g, 'Comment', class Comment extends g.Node {});
  def(g, 'ShadowRoot', class ShadowRoot extends g.Node {});
  def(g, 'Selection', class Selection {}); def(g, 'CSSStyleSheet', class CSSStyleSheet { constructor() { this.cssRules = []; } insertRule() { return 0; } deleteRule() {} replace() { return Promise.resolve(this); } replaceSync() {} });
  def(g, 'DOMException', class DOMException extends Error { constructor(m, n) { super(m); this.name = n || 'Error'; this.code = 0; } });
  def(g, 'Image', function Image(w, h) { const i = doc.createElement('img'); if (w) i.setAttribute('width', w); if (h) i.setAttribute('height', h); return i; });
  def(g, 'Option', function Option(t, v) { const o = doc.createElement('option'); if (t !== undefined) o.textContent = t; if (v !== undefined) o.setAttribute('value', v); return o; });
  def(g, 'Audio', function Audio(src) { const a = doc.createElement('audio'); if (src) a.setAttribute('src', src); a.play = () => Promise.resolve(); a.pause = noop; a.canPlayType = () => ''; a.load = noop; return a; });
  def(E, 'canPlayType', () => ''); def(E, 'play', () => Promise.resolve()); def(E, 'pause', noop); def(E, 'load', noop);
  def(g, 'customElements', { define: noop, get: () => undefined, whenDefined: () => Promise.resolve(), upgrade: noop });
  def(g, 'trustedTypes', { createPolicy: (n, p) => ({ createHTML: (s) => (p && p.createHTML ? p.createHTML(s) : s), createScript: (s) => s, createScriptURL: (s) => s }) });
  def(g, 'MediaSource', undefined); delete g.MediaSource;
  def(g, 'ImageData', class ImageData { constructor(w, h) { this.width = w; this.height = h; this.data = new Uint8ClampedArray(w * h * 4); } });
  def(g, 'Notification', class Notification { static get permission() { return 'denied'; } static requestPermission() { return Promise.resolve('denied'); } });
  def(g, 'speechSynthesis', { speak: noop, cancel: noop, getVoices: () => [], addEventListener: noop });

  // ---------- Blob / File / FormData / AbortController / Request ----------
  class Blob { constructor(parts, o) { this._s = (parts || []).map((p) => (p && p._s !== undefined ? p._s : typeof p === 'string' ? p : p && p.byteLength !== undefined ? unutf8(new Uint8Array(p.buffer || p)) : String(p))).join(''); this.type = (o && o.type) || ''; this.size = utf8(this._s).length; } text() { return Promise.resolve(this._s); } arrayBuffer() { return Promise.resolve(new Uint8Array(utf8(this._s)).buffer); } slice(a, b, t) { return new Blob([this._s.slice(a, b)], { type: t }); } stream() { throw new Error('unsupported'); } }
  def(g, 'Blob', Blob);
  def(g, 'File', class File extends Blob { constructor(p, n, o) { super(p, o); this.name = n; this.lastModified = Date.now(); } });
  def(g, 'FileReader', class FileReader extends g.EventTarget { constructor() { super(); this.result = null; this.readyState = 0; } _done(r) { this.result = r; this.readyState = 2; g.setTimeout(() => { const e = new g.Event('load'); if (this.onload) this.onload(e); this.dispatchEvent(e); const e2 = new g.Event('loadend'); if (this.onloadend) this.onloadend(e2); this.dispatchEvent(e2); }, 0); } readAsText(b) { this._done(b._s); } readAsDataURL(b) { this._done('data:' + (b.type || 'application/octet-stream') + ';base64,' + g.btoa(b._s)); } readAsArrayBuffer(b) { this._done(new Uint8Array(utf8(b._s)).buffer); } abort() {} });
  def(g, 'FormData', class FormData { constructor(form) { this._l = []; if (form && form.querySelectorAll) form.querySelectorAll('input,select,textarea').forEach((el) => { const n = el.getAttribute('name'); if (n) this._l.push([n, el.value || '']); }); } append(k, v) { this._l.push([String(k), v]); } set(k, v) { this.delete(k); this.append(k, v); } get(k) { const p = this._l.find((x) => x[0] === k); return p ? p[1] : null; } getAll(k) { return this._l.filter((x) => x[0] === k).map((x) => x[1]); } has(k) { return this._l.some((x) => x[0] === k); } delete(k) { this._l = this._l.filter((x) => x[0] !== k); } forEach(f) { this._l.forEach((p) => f(p[1], p[0], this)); } entries() { return this._l[Symbol.iterator](); } keys() { return this._l.map((p) => p[0])[Symbol.iterator](); } values() { return this._l.map((p) => p[1])[Symbol.iterator](); } [Symbol.iterator]() { return this.entries(); } });
  class AbortSignal extends g.EventTarget { constructor() { super(); this.aborted = false; this.reason = undefined; } throwIfAborted() { if (this.aborted) throw this.reason; } static abort(r) { const s = new AbortSignal(); s.aborted = true; s.reason = r; return s; } static timeout(ms) { const c = new AbortController(); g.setTimeout(() => c.abort(), ms); return c.signal; } }
  class AbortController { constructor() { this.signal = new AbortSignal(); } abort(r) { const s = this.signal; if (s.aborted) return; s.aborted = true; s.reason = r === undefined ? new g.DOMException('The operation was aborted.', 'AbortError') : r; const e = new g.Event('abort'); if (s.onabort) s.onabort(e); s.dispatchEvent(e); } }
  def(g, 'AbortSignal', AbortSignal); def(g, 'AbortController', AbortController);
  def(g, 'Request', class Request { constructor(i, init) { init = init || {}; this.url = i && i.url ? i.url : String(i); this.method = (init.method || (i && i.method) || 'GET').toUpperCase(); this.headers = new g.Headers(init.headers || (i && i.headers)); this.body = init.body === undefined ? null : init.body; this.signal = init.signal || null; this.credentials = init.credentials || 'same-origin'; this.mode = init.mode || 'cors'; this.cache = 'default'; this.redirect = 'follow'; } clone() { return new g.Request(this); } text() { return Promise.resolve(String(this.body || '')); } json() { return this.text().then(JSON.parse); } });
  const fetch0 = g.fetch;
  g.fetch = (i, init) => { if (i && typeof i === 'object' && i.url !== undefined) { init = Object.assign({ method: i.method, headers: i.headers, body: i.body }, init); i = i.url; } if (init && init.signal && init.signal.aborted) return Promise.reject(init.signal.reason); return fetch0(i, init); };
  def(g, 'MessageChannel', class MessageChannel { constructor() { const mkp = () => { const p = new g.EventTarget(); p.onmessage = null; p.start = noop; p.close = noop; return p; }; const a = mkp(), b = mkp(); const link = (x, y) => { x.postMessage = (m) => g.setTimeout(() => { const e = new g.Event('message'); e.data = m; if (y.onmessage) y.onmessage(e); y.dispatchEvent(e); }, 0); }; link(a, b); link(b, a); this.port1 = a; this.port2 = b; } });
  def(g, 'BroadcastChannel', class BroadcastChannel extends g.EventTarget { constructor(n) { super(); this.name = n; } postMessage() {} close() {} });
  def(g, 'Worker', class Worker extends g.EventTarget { constructor() { super(); g.setTimeout(() => { const e = new g.Event('error'); if (this.onerror) this.onerror(e); }, 0); } postMessage() {} terminate() {} });
  def(g, 'SharedWorker', g.Worker);
  const never = (name) => class extends g.EventTarget { constructor(u) { super(); this.url = u; this.readyState = 3; g.setTimeout(() => { const e = new g.Event('error'); if (this.onerror) this.onerror(e); this.dispatchEvent(e); }, 0); } send() { throw new Error('InvalidStateError'); } close() {} };
  def(g, 'WebSocket', never('WebSocket')); def(g, 'EventSource', never('EventSource'));
  def(g, 'indexedDB', { open() { const r = new g.EventTarget(); g.setTimeout(() => { r.error = new Error('unsupported'); const e = new g.Event('error'); if (r.onerror) r.onerror(e); r.dispatchEvent(e); }, 0); return r; }, deleteDatabase() { return {}; } });
  def(g, 'caches', { open: () => Promise.resolve({ match: () => Promise.resolve(undefined), put: () => Promise.resolve(), add: () => Promise.resolve(), keys: () => Promise.resolve([]), delete: () => Promise.resolve(false) }), match: () => Promise.resolve(undefined), has: () => Promise.resolve(false), keys: () => Promise.resolve([]), delete: () => Promise.resolve(false) });

  // ---------- storage with Storage semantics (also usable as obj[key]) ----------
  const mkStorage = (kind) => {
    const call = (op, k, v) => g.__native('storage', kind, op, String(k), String(v));
    const keys = () => JSON.parse(call('keys', '', ''));
    const has = (k) => call('get', k, '') !== null;
    const set = (k, v) => { if (!call('set', k, v)) { const e = new Error('Storage quota exceeded'); e.name = 'QuotaExceededError'; throw e; } };
    const api = { getItem: (k) => call('get', k, ''), setItem: set, removeItem: (k) => { call('remove', k, ''); }, clear: () => { call('clear', '', ''); }, key: (i) => keys()[i] ?? null };
    return new Proxy(api, {
      get(t, p) { if (p === 'length') return keys().length; if (p in t) return t[p]; return typeof p === 'string' && has(p) ? call('get', p, '') : undefined; },
      set(t, p, v) { set(p, v); return true; },
      deleteProperty(t, p) { call('remove', p, ''); return true; },
      has(t, p) { return p in t || (typeof p === 'string' && has(p)); },
      ownKeys() { return keys(); },
      getOwnPropertyDescriptor(t, p) { return typeof p === 'string' && has(p) ? { value: call('get', p, ''), enumerable: true, configurable: true, writable: true } : undefined; },
    });
  };
  g.localStorage = mkStorage('local'); g.sessionStorage = mkStorage('session');
  def(g, 'Storage', class Storage {});

  // ---------- Intl (minimal, English only) ----------
  if (typeof g.Intl === 'undefined') {
    const pad = (n, w) => ('0000' + n).slice(-(w || 2));
    g.Intl = {
      DateTimeFormat: class DateTimeFormat { constructor(l, o) { this.o = o || {}; } format(d) { d = d ? new Date(d) : new Date(); const o = this.o; const mon = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']; if (o.month === 'long' || o.month === 'short') return (o.day ? d.getDate() + ' ' : '') + (o.month === 'long' ? mon[d.getMonth()] : mon[d.getMonth()].slice(0, 3)) + (o.year ? ' ' + d.getFullYear() : ''); if (o.hour || o.minute) return pad(d.getHours()) + ':' + pad(d.getMinutes()); return d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()); } formatToParts(d) { return [{ type: 'literal', value: this.format(d) }]; } resolvedOptions() { return { locale: 'en-US', timeZone: 'UTC', calendar: 'gregory', numberingSystem: 'latn' }; } static supportedLocalesOf(l) { return [].concat(l || []); } },
      NumberFormat: class NumberFormat { constructor(l, o) { this.o = o || {}; } format(n) { n = Number(n); const o = this.o; let fd = o.maximumFractionDigits !== undefined ? o.maximumFractionDigits : (o.style === 'currency' ? 2 : 3); const mn = o.minimumFractionDigits || (o.style === 'currency' ? 2 : 0); let s = n.toFixed(Math.max(fd, mn)); if (fd > mn) s = s.replace(new RegExp('(\\.\\d{' + mn + '}\\d*?)0+$'), '$1').replace(/\.$/, ''); const parts = s.split('.'); parts[0] = parts[0].replace(/\B(?=(\d{3})+(?!\d))/g, ','); s = parts.join('.'); if (o.style === 'percent') return Math.round(n * 100) + '%'; if (o.style === 'currency') return (o.currency === 'EUR' ? '€' : o.currency === 'GBP' ? '£' : '$') + s; return s; } formatToParts(n) { return [{ type: 'integer', value: this.format(n) }]; } resolvedOptions() { return { locale: 'en-US' }; } static supportedLocalesOf(l) { return [].concat(l || []); } },
      Collator: class Collator { constructor(l, o) { this.o = o || {}; this.compare = (a, b) => { a = String(a); b = String(b); if (this.o.sensitivity === 'base' || this.o.sensitivity === 'accent') { a = a.toLowerCase(); b = b.toLowerCase(); } return a < b ? -1 : a > b ? 1 : 0; }; } resolvedOptions() { return { locale: 'en-US' }; } },
      PluralRules: class PluralRules { select(n) { return n === 1 ? 'one' : 'other'; } resolvedOptions() { return { locale: 'en-US' }; } },
      RelativeTimeFormat: class RelativeTimeFormat { format(v, u) { u = String(u).replace(/s$/, ''); const a = Math.abs(v); const t = a + ' ' + u + (a === 1 ? '' : 's'); return v < 0 ? t + ' ago' : 'in ' + t; } },
      ListFormat: class ListFormat { constructor(l, o) { this.t = (o && o.type) === 'disjunction' ? 'or' : 'and'; } format(a) { a = Array.from(a); return a.length < 3 ? a.join(' ' + this.t + ' ') : a.slice(0, -1).join(', ') + ', ' + this.t + ' ' + a[a.length - 1]; } },
      Segmenter: class Segmenter { segment(s) { return Array.from(String(s)).map((c, i) => ({ segment: c, index: i, input: s, isWordLike: /\w/.test(c) })); } },
      DisplayNames: class DisplayNames { of(c) { return c; } },
      getCanonicalLocales: (l) => [].concat(l || []),
      supportedValuesOf: () => [],
    };
  }
  // DateTimeFormat / NumberFormat / Collator may be called without `new`
  for (const k of ['DateTimeFormat', 'NumberFormat', 'Collator']) {
    const C = g.Intl[k]; if (!C || C.__callable) continue;
    const f = function (...a) { return new C(...a); };
    f.prototype = C.prototype; f.supportedLocalesOf = C.supportedLocalesOf || ((l) => [].concat(l || [])); f.__callable = true;
    g.Intl[k] = f;
  }
  try { if (!Date.prototype.toLocaleDateString || Date.prototype.toLocaleDateString.length === undefined) throw 0; } catch (e) {}
  // ---------- observers that fire once so lazy loaders do not wait forever ----------
  g.IntersectionObserver = class IntersectionObserver { constructor(cb) { this.cb = cb; this.root = null; this.rootMargin = '0px'; this.thresholds = [0]; } observe(el) { const cb = this.cb; g.setTimeout(() => { try { cb([{ target: el, isIntersecting: true, intersectionRatio: 1, boundingClientRect: el.getBoundingClientRect(), intersectionRect: el.getBoundingClientRect(), rootBounds: null, time: g.performance.now() }], this); } catch (e) { N('log', 'error', String(e)); } }, 0); } unobserve() {} disconnect() {} takeRecords() { return []; } };
  g.ResizeObserver = class ResizeObserver { constructor(cb) { this.cb = cb; } observe(el) { const cb = this.cb; g.setTimeout(() => { try { cb([{ target: el, contentRect: el.getBoundingClientRect(), borderBoxSize: [{ inlineSize: 0, blockSize: 0 }], contentBoxSize: [{ inlineSize: 0, blockSize: 0 }] }], this); } catch (e) {} }, 0); } unobserve() {} disconnect() {} };
  g.getComputedStyle = (el) => {
    const s = el.style;
    const fromEngine = (k) => { const v = N('computed', el.__id, k, String(g.performance.now())); return v === null ? undefined : v; };
    const get = (k) => { const v = fromEngine(k); if (v !== undefined) return v; const i = s.getPropertyValue(k); return i || (k === 'display' ? 'block' : k === 'visibility' ? 'visible' : k === 'position' ? 'static' : k === 'opacity' ? '1' : ''); };
    return new Proxy({}, { get(_, p) { if (p === 'getPropertyValue') return get; if (typeof p === 'string') return get(p.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase())); return undefined; } });
  };
  // window-level unhandled errors are logged, not fatal
  g.__onerr = (e) => { N('log', 'error', String(e && e.stack || e)); };
})(globalThis);
