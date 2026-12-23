(function (g) {
  const N = g.__native;
  const nodes = new Map();
  const J = (s) => JSON.parse(s);
  function wrap(id) {
    if (id < 0) return null;
    let w = nodes.get(id);
    if (!w) {
      const t = +N('nodeType', id);
      w = t === 1 ? new Element(id) : (t === 11 ? new DocumentFragment(id) : (t === 3 ? new Text(id) : (t === 8 ? new Comment(id) : new Node(id))));
      nodes.set(id, w);
    }
    return w;
  }
  const unwrap = (n) => (n && n.__id !== undefined ? n.__id : -1);
  const kebab = (s) => s.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());

  class EventTarget {
    constructor() { Object.defineProperty(this, '__l', { value: {}, enumerable: false }); }
    addEventListener(t, f, o) {
      if (!f) return;
      const capture = o === true || !!(o && o.capture);
      const l = (this.__l[t] = this.__l[t] || []);
      if (!l.some((x) => x.f === f && x.capture === capture)) l.push({ f, capture, once: !!(o && o.once) });
    }
    removeEventListener(t, f, o) {
      const capture = o === true || !!(o && o.capture);
      const l = this.__l[t] || [], i = l.findIndex((x) => x.f === f && x.capture === capture);
      if (i >= 0) { l[i].removed = true; l.splice(i, 1); }
    }
    // capture (root to target), then target, then bubble (target to root)
    dispatchEvent(ev) {
      ev.target = ev.target || this;
      const path = [this];
      for (let n = this; n && n !== g.__wl;) {
        n = n === g.document ? g.__wl : (n.parentNode || (n.nodeType === 1 ? g.document : null));
        if (n) path.push(n);
      }
      for (let i = path.length - 1; i > 0 && !ev.__stop; i--) invoke(path[i], ev, true);
      if (!ev.__stop) invoke(this, ev, true);
      if (!ev.__stopNow) invoke(this, ev, false);
      for (let i = 1; ev.bubbles && i < path.length && !ev.__stop; i++) invoke(path[i], ev, false);
      ev.currentTarget = null;
      return !ev.defaultPrevented;
    }
  }
  function invoke(node, ev, capture) {
    const self = node === g.__wl ? g : node;
    ev.currentTarget = self;
    const call = (f) => { try { if (typeof f === 'function') f.call(self, ev); else f.handleEvent(ev); } catch (e) { console.error(String(e)); } };
    for (const x of (node.__l[ev.type] || []).slice()) {
      if (ev.__stopNow) return;
      if (x.removed || x.capture !== capture) continue;
      if (x.once) node.removeEventListener(ev.type, x.f, x.capture);
      call(x.f);
    }
    const h = self['on' + ev.type];
    if (!capture && !ev.__stopNow && typeof h === 'function') call(h);
  }
  class Event {
    constructor(type, init) { this.type = type; this.bubbles = !!(init && init.bubbles); this.cancelable = !!(init && init.cancelable); this.defaultPrevented = false; }
    preventDefault() { this.defaultPrevented = true; }
    stopPropagation() { this.__stop = true; }
    stopImmediatePropagation() { this.__stop = this.__stopNow = true; }
  }
  class CustomEvent extends Event { constructor(t, i) { super(t, i); this.detail = i && i.detail; } }

  class Node extends EventTarget {
    constructor(id) { super(); Object.defineProperty(this, '__id', { value: id, enumerable: false }); }
    get nodeType() { return +N('nodeType', this.__id); }
    get parentNode() { return wrap(+N('parent', this.__id)); }
    get parentElement() { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; }
    get childNodes() { return J(N('children', this.__id)).map(wrap); }
    get firstChild() { return this.childNodes[0] || null; }
    get lastChild() { const c = this.childNodes; return c[c.length - 1] || null; }
    get nextSibling() { return wrap(+N('sibling', this.__id, 1)); }
    get previousSibling() { return wrap(+N('sibling', this.__id, -1)); }
    get ownerDocument() { return g.document; }
    get textContent() { return N('text', this.__id); }
    set textContent(v) { N('setText', this.__id, String(v)); }
    appendChild(c) { N('append', this.__id, unwrap(c)); return c; }
    removeChild(c) { N('remove', unwrap(c)); return c; }
    insertBefore(c, r) { N('insertBefore', this.__id, unwrap(c), unwrap(r)); return c; }
    replaceChild(n, o) { this.insertBefore(n, o); this.removeChild(o); return o; }
    remove() { N('remove', this.__id); }
    contains(o) { for (let n = o; n; n = n.parentNode) if (n === this) return true; return false; }
    hasChildNodes() { return this.childNodes.length > 0; }
    cloneNode(deep) { return wrap(+N('clone', this.__id, deep ? 1 : 0)); }
  }
  class Text extends Node {
    get data() { return N('text', this.__id); }
    set data(v) { N('setText', this.__id, String(v)); }
    get nodeValue() { return this.data; }
    set nodeValue(v) { this.data = v; }
    get nodeName() { return '#text'; }
    get length() { return this.data.length; }
    get wholeText() { return this.data; }
    substringData(o, n) { return this.data.substr(o, n); }
    appendData(s) { this.data = this.data + s; }
    insertData(o, s) { const d = this.data; this.data = d.slice(0, o) + s + d.slice(o); }
    deleteData(o, n) { const d = this.data; this.data = d.slice(0, o) + d.slice(o + n); }
    replaceData(o, n, s) { const d = this.data; this.data = d.slice(0, o) + s + d.slice(o + n); }
    splitText(o) {
      const d = this.data, tail = g.document.createTextNode(d.slice(o));
      this.data = d.slice(0, o);
      const p = this.parentNode;
      if (p) p.insertBefore(tail, this.nextSibling);
      return tail;
    }
  }
  class Comment extends Text { get nodeName() { return '#comment'; } }
  class DocumentFragment extends Node {
    get nodeName() { return '#document-fragment'; }
    get children() { return this.childNodes.filter((n) => n.nodeType === 1); }
    get firstElementChild() { return this.children[0] || null; }
    get lastElementChild() { const c = this.children; return c[c.length - 1] || null; }
    get childElementCount() { return this.children.length; }
    get innerHTML() { return this.childNodes.map((n) => (n.nodeType === 1 ? n.outerHTML : n.textContent)).join(''); }
    set innerHTML(v) { N('setInner', this.__id, String(v)); }
    append(...xs) { xs.forEach((x) => this.appendChild(typeof x === 'string' ? g.document.createTextNode(x) : x)); }
    prepend(...xs) { const f = this.firstChild; xs.forEach((x) => this.insertBefore(typeof x === 'string' ? g.document.createTextNode(x) : x, f)); }
    querySelector(s) { return this.querySelectorAll(s)[0] || null; }
    querySelectorAll(s) { return this.children.flatMap((c) => [...(c.matches(s) ? [c] : []), ...c.querySelectorAll(s)]); }
    getElementById(id) { return this.querySelector('#' + id); }
  }
  function isFocusable(e) {
    if (e.nodeType !== 1 || e.hasAttribute('disabled')) return false;
    const t = e.localName;
    if (t === 'input') return (e.getAttribute('type') || '').toLowerCase() !== 'hidden';
    return ['select', 'textarea', 'button', 'summary', 'iframe'].includes(t) || ((t === 'a' || t === 'area') && e.hasAttribute('href')) || e.hasAttribute('tabindex') || e.hasAttribute('contenteditable');
  }
  class Element extends Node {
    get tagName() { return N('tag', this.__id).toUpperCase(); }
    get nodeName() { return this.tagName; }
    get localName() { return N('tag', this.__id); }
    get id() { return this.getAttribute('id') || ''; }
    set id(v) { this.setAttribute('id', v); }
    get className() { return this.getAttribute('class') || ''; }
    set className(v) { this.setAttribute('class', v); }
    get classList() {
      const el = this;
      const list = () => el.className.split(/\s+/).filter(Boolean);
      return {
        add(...c) { const l = list(); c.forEach((x) => l.includes(x) || l.push(x)); el.className = l.join(' '); },
        remove(...c) { el.className = list().filter((x) => !c.includes(x)).join(' '); },
        contains(c) { return list().includes(c); },
        toggle(c, force) { const has = list().includes(c); const want = force === undefined ? !has : force; if (want) this.add(c); else this.remove(c); return want; },
      };
    }
    get children() { return this.childNodes.filter((n) => n.nodeType === 1); }
    get firstElementChild() { return this.children[0] || null; }
    get childElementCount() { return this.children.length; }
    get innerHTML() { return this.localName === 'template' ? this.content.innerHTML : N('innerHTML', this.__id); }
    set innerHTML(v) { if (this.localName === 'template') this.content.innerHTML = v; else N('setInner', this.__id, String(v)); }
    get outerHTML() { return N('outerHTML', this.__id); }
    set outerHTML(v) {
      const p = this.parentNode;
      if (!p) return;
      const t = g.document.createElement(p.nodeType === 1 ? p.localName : 'div');
      t.innerHTML = String(v);
      while (t.firstChild) p.insertBefore(t.firstChild, this);
      p.removeChild(this);
    }
    // <template>: parsed children move into the content fragment the first time it is used
    get content() {
      if (this.localName !== 'template') return undefined;
      if (!this.__content) {
        const f = g.document.createDocumentFragment();
        while (this.firstChild) f.appendChild(this.firstChild);
        Object.defineProperty(this, '__content', { value: f, enumerable: false });
      }
      return this.__content;
    }
    get innerText() { return this.textContent; }
    set innerText(v) { this.textContent = v; }
    get attributes() { return J(N('attrs', this.__id)); }
    getAttribute(n) { const v = N('getAttr', this.__id, String(n)); return v === null ? null : v; }
    setAttribute(n, v) { N('setAttr', this.__id, String(n), String(v)); }
    removeAttribute(n) { N('removeAttr', this.__id, String(n)); }
    hasAttribute(n) { return this.getAttribute(n) !== null; }
    get value() { return this.getAttribute('value') || ''; }
    set value(v) { this.setAttribute('value', v); }
    get href() { return this.getAttribute('href') || ''; }
    get src() { return this.getAttribute('src') || ''; }
    get hidden() { return this.hasAttribute('hidden'); }
    set hidden(v) { if (v) this.setAttribute('hidden', ''); else this.removeAttribute('hidden'); }
    get style() {
      const el = this;
      const read = () => { const m = {}; (el.getAttribute('style') || '').split(';').forEach((d) => { const i = d.indexOf(':'); if (i > 0) m[d.slice(0, i).trim()] = d.slice(i + 1).trim(); }); return m; };
      const write = (m) => el.setAttribute('style', Object.keys(m).map((k) => k + ':' + m[k]).join(';'));
      return new Proxy({}, {
        get(_, p) {
          if (p === 'setProperty') return (k, v) => { const m = read(); m[k] = v; write(m); };
          if (p === 'removeProperty') return (k) => { const m = read(); delete m[k]; write(m); };
          if (p === 'getPropertyValue') return (k) => read()[k] || '';
          if (p === 'cssText') return el.getAttribute('style') || '';
          return read()[kebab(String(p))] || '';
        },
        set(_, p, v) { const m = read(); if (p === 'cssText') { el.setAttribute('style', v); return true; } if (v === '' || v == null) delete m[kebab(String(p))]; else m[kebab(String(p))] = String(v); write(m); return true; },
      });
    }
    querySelector(s) { return wrap(+N('query', this.__id, s, 0)); }
    querySelectorAll(s) { return J(N('queryAll', this.__id, s)).map(wrap); }
    matches(s) { return N('matches', this.__id, s) === '1'; }
    closest(s) { for (let n = this; n && n.nodeType === 1; n = n.parentNode) if (n.matches(s)) return n; return null; }
    getElementsByTagName(t) { return this.querySelectorAll(t); }
    getElementsByClassName(c) { return this.querySelectorAll('.' + c.trim().split(/\s+/).join('.')); }
    // [x, y, w, h, borderTop, borderRight, borderBottom, borderLeft] from a real layout, or null (detached / not rendered)
    __geom() { const v = N('rect', this.__id, String(now)); return v === null ? null : J(v); }
    getBoundingClientRect() {
      const r = this.__geom() || [0, 0, 0, 0, 0, 0, 0, 0], sy = g.scrollY || 0, sx = g.scrollX || 0;
      const x = r[0] - sx, y = r[1] - sy;
      return { x, y, left: x, top: y, width: r[2], height: r[3], right: x + r[2], bottom: y + r[3], toJSON() { return { x, y, width: r[2], height: r[3] }; } };
    }
    get clientWidth() { if (this === g.document.documentElement) return g.innerWidth; const r = this.__geom(); return r ? Math.round(r[2] - r[5] - r[7]) : 0; }
    get clientHeight() { if (this === g.document.documentElement) return g.innerHeight; const r = this.__geom(); return r ? Math.round(r[3] - r[4] - r[6]) : 0; }
    focus() {
      if (!isFocusable(this) || g.__focused === this) return;
      const prev = g.__focused;
      if (prev) prev.blur();
      g.__focused = this;
      this.dispatchEvent(new Event('focus'));
      this.dispatchEvent(new Event('focusin', { bubbles: true }));
    }
    blur() {
      if (g.__focused !== this) return;
      g.__focused = null;
      this.dispatchEvent(new Event('blur'));
      this.dispatchEvent(new Event('focusout', { bubbles: true }));
    } click() { this.dispatchEvent(new Event('click', { bubbles: true })); }
    append(...xs) { xs.forEach((x) => this.appendChild(typeof x === 'string' ? document.createTextNode(x) : x)); }
    prepend(...xs) { const f = this.firstChild; xs.forEach((x) => this.insertBefore(typeof x === 'string' ? document.createTextNode(x) : x, f)); }
    getContext() { return null; }
  }

  const document = new EventTarget();
  Object.assign(document, {
    nodeType: 9,
    createElement(t) { return wrap(+N('createEl', String(t))); },
    createElementNS(ns, t) { return wrap(+N('createEl', String(t))); },
    createTextNode(s) { return wrap(+N('createText', String(s))); },
    createDocumentFragment() { return wrap(+N('createEl', '#document-fragment')); },
    getElementById(id) { return wrap(+N('byId', String(id))); },
    querySelector(s) { return this.documentElement.querySelector(s); },
    querySelectorAll(s) { return this.documentElement.querySelectorAll(s); },
    getElementsByTagName(t) { return this.querySelectorAll(t); },
    getElementsByClassName(c) { return this.documentElement.getElementsByClassName(c); },
    createEvent() { return new Event(''); },
    readyState: 'loading',
    referrer: '',
    hasFocus() { return true; },
  });
  Object.defineProperty(document, 'cookie', { get() { return N('cookie', 'get'); }, set(v) { N('cookie', 'set', String(v)); }, configurable: true });
  Object.defineProperty(document, 'title', { get() { const t = wrap(+N('root', 'title')); return t ? t.textContent : ''; }, set(v) { const t = wrap(+N('root', 'title')); if (t) t.textContent = v; } });
  Object.defineProperty(document, 'URL', { get() { return g.location.href; } });
  Object.defineProperty(document, 'documentElement', { get() { return wrap(+N('root', 'html')); } });
  Object.defineProperty(document, 'body', { get() { return wrap(+N('root', 'body')); } });
  Object.defineProperty(document, 'head', { get() { return wrap(+N('root', 'head')); } });

  const logger = (lvl) => (...a) => N('log', lvl, a.map((x) => { try { return (x instanceof Error ? (x.stack || String(x)) : typeof x === 'object' ? JSON.stringify(x) : String(x)); } catch (e) { return String(x); } }).join(' '));
  g.console = { log: logger('log'), info: logger('info'), warn: logger('warn'), error: logger('error'), debug: logger('debug'), trace() {}, group() {}, groupEnd() {}, time() {}, timeEnd() {}, assert() {}, table: logger('log'), dir: logger('log') };

  // Timers. Rust runs one at a time (`__runOne`) so promise jobs drain between tasks.
  const timers = []; let seq = 0, tid = 0, now = 0;
  const addTimer = (f, ms, a, rep) => { const id = ++tid; timers.push({ id, at: now + Math.max(rep ? 1 : 0, +ms || 0), seq: seq++, f, a, rep }); return id; };
  g.setTimeout = (f, ms, ...a) => addTimer(f, ms, a, 0);
  g.setInterval = (f, ms, ...a) => addTimer(f, ms, a, Math.max(1, +ms || 0));
  g.clearTimeout = g.clearInterval = (id) => { const i = timers.findIndex((t) => t.id === id); if (i >= 0) timers.splice(i, 1); };
  // Animation frames: every callback queued before a frame shares that frame's timestamp.
  const frames = new Map(); let rafId = 0, framePending = false;
  const runFrame = () => {
    framePending = false;
    const ids = [...frames.keys()], stamp = now;
    for (const id of ids) {
      const f = frames.get(id);
      if (!f) continue; // cancelled by an earlier callback of this frame
      frames.delete(id);
      try { f(stamp); } catch (e) { console.error('raf: ' + String(e)); }
    }
  };
  g.requestAnimationFrame = (f) => {
    frames.set(++rafId, f);
    if (!framePending) { framePending = true; addTimer(runFrame, 16, [], 0); }
    return rafId;
  };
  g.cancelAnimationFrame = (id) => { frames.delete(id); };
  g.queueMicrotask = (f) => Promise.resolve().then(f);
  g.__seq = () => seq;
  // `live`: `limit` is the real clock. Otherwise time jumps to each timer (page load, headless).
  // Timers created at or after `before` wait for the next turn.
  g.__runOne = (limit, live, before) => {
    let best = -1;
    for (let i = 0; i < timers.length; i++) {
      const t = timers[i];
      if (t.at > limit || t.seq >= before) continue;
      if (best < 0 || t.at < timers[best].at || (t.at === timers[best].at && t.seq < timers[best].seq)) best = i;
    }
    if (best < 0) return false;
    const t = timers.splice(best, 1)[0];
    now = Math.max(now, live ? limit : t.at);
    N('clock', String(now));
    if (t.rep) { t.at = now + t.rep; t.seq = seq++; timers.push(t); }
    try { if (typeof t.f === 'function') t.f(...t.a); } catch (e) { console.error('timer: ' + String(e)); }
    return true;
  };
  g.__setClock = (ms) => { now = Math.max(now, ms); N('clock', String(now)); };
  g.__nextDelay = () => (timers.length ? Math.max(0, Math.min(...timers.map((t) => t.at)) - now) : -1);

  const loc = N('location');
  const u = new URL_(loc);
  function URL_(href) { this.href = href; const m = /^(\w+:)\/\/([^\/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/.exec(href) || []; this.protocol = m[1] || ''; this.host = this.hostname = m[2] || ''; this.pathname = m[3] || '/'; this.search = m[4] || ''; this.hash = m[5] || ''; this.origin = this.protocol + '//' + this.host; this.toString = () => this.href; }
  g.URL = g.URL || URL_;
  g.location = Object.assign(u, { assign() {}, replace() {}, reload() {} });
  g.navigator = { userAgent: N('ua'), language: 'en-US', languages: ['en-US'], platform: 'Linux', onLine: true, hardwareConcurrency: 1, cookieEnabled: true };
  g.screen = { width: +N('vw'), height: +N('vh'), availWidth: +N('vw'), availHeight: +N('vh'), colorDepth: 24 };
  g.innerWidth = +N('vw'); g.innerHeight = +N('vh'); g.devicePixelRatio = 1;
  g.history = { pushState() {}, replaceState() {}, back() {}, forward() {}, length: 1 };
  g.matchMedia = (q) => ({ matches: false, media: q, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} });
  g.getComputedStyle = (el) => el.style;
  g.performance = { now: () => now };
  class Headers {
    constructor(init) { this.m = {}; if (init) for (const k in init) this.m[k.toLowerCase()] = String(init[k]); }
    get(k) { const v = this.m[String(k).toLowerCase()]; return v === undefined ? null : v; }
    has(k) { return String(k).toLowerCase() in this.m; }
    set(k, v) { this.m[String(k).toLowerCase()] = String(v); }
    append(k, v) { this.set(k, v); }
    forEach(f) { for (const k in this.m) f(this.m[k], k, this); }
    entries() { return Object.entries(this.m)[Symbol.iterator](); }
  }
  class Response {
    constructor(body, init) { init = init || {}; this._b = body == null ? '' : String(body); this.status = init.status === undefined ? 200 : init.status; this.ok = this.status >= 200 && this.status < 300; this.statusText = init.statusText || ''; this.headers = new Headers(init.headers); this.url = init.url || ''; this.bodyUsed = false; }
    text() { this.bodyUsed = true; return Promise.resolve(this._b); }
    json() { this.bodyUsed = true; try { return Promise.resolve(JSON.parse(this._b)); } catch (e) { return Promise.reject(e); } }
    clone() { return new Response(this._b, { status: this.status, headers: this.headers.m, url: this.url }); }
  }
  function rawFetch(method, url, headers, body) {
    const hs = Object.keys(headers || {}).map((k) => k + ':' + headers[k]).join('\n');
    return J(N('fetch', method, String(url), hs, body == null ? '' : String(body)));
  }
  g.Headers = Headers; g.Response = Response;
  g.fetch = (input, init) => new Promise((resolve, reject) => {
    init = init || {};
    const url = typeof input === 'string' ? input : (input && (input.url || String(input)));
    let headers = {};
    if (init.headers) { if (init.headers instanceof Headers) headers = init.headers.m; else for (const k in init.headers) headers[k] = init.headers[k]; }
    const r = rawFetch((init.method || 'GET').toUpperCase(), url, headers, init.body);
    if (r.error) { reject(new TypeError('Failed to fetch: ' + r.error)); return; }
    resolve(new Response(r.body, { status: r.status, headers: r.headers, url: r.url }));
  });
  g.XMLHttpRequest = class XMLHttpRequest extends EventTarget {
    constructor() { super(); this.readyState = 0; this.status = 0; this.responseText = ''; this.response = ''; this.responseType = ''; this._h = {}; this._rh = {}; }
    open(m, u, async) { this._m = m; this._u = u; this._async = async !== false; this.readyState = 1; }
    setRequestHeader(k, v) { this._h[k] = v; }
    getResponseHeader(k) { const v = this._rh[String(k).toLowerCase()]; return v === undefined ? null : v; }
    getAllResponseHeaders() { return Object.keys(this._rh).map((k) => k + ': ' + this._rh[k]).join('\r\n'); }
    abort() {}
    overrideMimeType() {}
    _fire(t) { const ev = new Event(t); this.dispatchEvent(ev); }
    send(body) {
      const run = () => {
        const r = rawFetch(this._m, this._u, this._h, body);
        if (r.error) { this.readyState = 4; this._fire('readystatechange'); this._fire('error'); this._fire('loadend'); return; }
        this.status = r.status; this.statusText = ''; this._rh = r.headers; this.responseText = r.body; this.responseURL = r.url;
        try { this.response = this.responseType === 'json' ? JSON.parse(r.body) : r.body; } catch (e) { this.response = null; }
        this.readyState = 4; this._fire('readystatechange'); this._fire('load'); this._fire('loadend');
      };
      if (this._async) g.setTimeout(run, 0); else run();
    }
  };
  g.MutationObserver = g.IntersectionObserver = g.ResizeObserver = class { observe() {} disconnect() {} unobserve() {} takeRecords() { return []; } };
  for (const n of ['HTMLIFrameElement','HTMLInputElement','HTMLTextAreaElement','HTMLSelectElement','HTMLAnchorElement','HTMLCanvasElement','HTMLImageElement','HTMLFormElement','HTMLButtonElement','HTMLOptionElement','HTMLTemplateElement','HTMLScriptElement','SVGElement','DocumentFragment','Comment','ShadowRoot','Window','Document','MessageChannel_unused']) { if (!g[n]) g[n] = class extends Element {}; }
  g.Document = class {}; g.Window = class {};
  Object.defineProperty(document, 'activeElement', { get() { const f = g.__focused; return f && document.documentElement.contains(f) ? f : document.body; } });
  Object.defineProperty(document, 'defaultView', { get() { return g; } });
  g.window = g.self = g.top = g.parent = g.globalThis;
  g.document = document;
  g.Node = Node; g.Element = Element; g.HTMLElement = Element; g.Text = Text; g.Event = Event; g.CustomEvent = CustomEvent; g.EventTarget = EventTarget;
  for (const k of ['addEventListener', 'removeEventListener', 'dispatchEvent']) g[k] = EventTarget.prototype[k].bind(Object.assign(g.__wl = g.__wl || {}, { __l: {} }));
  g.__fire = (type) => { document.readyState = type === 'DOMContentLoaded' ? 'interactive' : 'complete'; if (type === 'load') g.dispatchEvent(new Event('load')); else document.dispatchEvent(new Event(type, { bubbles: true })); };

  // ---- input delivered after load (see js::JsHandle) ----
  g.__now = () => now;
  g.__dispatch = (id, type, detail) => {
    const el = id < 0 ? document : wrap(id);
    if (!el) return '0|';
    const ev = new Event(type, { bubbles: true, cancelable: true });
    try { Object.assign(ev, JSON.parse(detail || '{}')); } catch (e) {}
    ev.target = el;
    const ok = el.dispatchEvent(ev);
    if (ok && type === 'click' && el.nodeType === 1 && N('tag', id) === 'input') {
      const t = (el.getAttribute('type') || '').toLowerCase();
      if (t === 'checkbox') { if (el.hasAttribute('checked')) el.removeAttribute('checked'); else el.setAttribute('checked', ''); el.dispatchEvent(Object.assign(new Event('change', { bubbles: true }), { target: el })); }
    }
    return (ok ? '0' : '1') + '|';
  };
  g.__input = (id, op, text) => {
    const el = wrap(id);
    if (!el) return '0|';
    let v = String(el.value || '');
    if (op === 'insert') v += text; else if (op === 'backspace') v = Array.from(v).slice(0, -1).join(''); else v = text;
    el.value = v;
    const ev = new Event('input', { bubbles: true });
    ev.data = op === 'insert' ? text : null; ev.inputType = op === 'insert' ? 'insertText' : 'deleteContentBackward'; ev.target = el;
    el.dispatchEvent(ev);
    return '0|';
  };
  g.__submit = (id) => {
    let f = wrap(id);
    f = f && (N('tag', id) === 'form' ? f : f.closest('form'));
    if (!f) return '0|';
    const ev = new Event('submit', { bubbles: true, cancelable: true }); ev.target = f;
    if (!f.dispatchEvent(ev)) return '1|';
    if ((f.getAttribute('method') || 'get').toLowerCase() !== 'get') return '0|';
    const enc = encodeURIComponent, parts = [];
    for (const el of f.querySelectorAll('input,select,textarea')) {
      const n = el.getAttribute('name'); if (!n || el.hasAttribute('disabled')) continue;
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (['submit', 'button', 'reset', 'file', 'image'].includes(t)) continue;
      if ((t === 'checkbox' || t === 'radio') && !el.hasAttribute('checked')) continue;
      parts.push(enc(n) + '=' + enc(el.value || '').replace(/%20/g, '+'));
    }
    const action = (f.getAttribute('action') || g.location.href).split('#')[0].split('?')[0];
    return '0|' + action + '?' + parts.join('&');
  };
  g.__tick = () => '0|';
})(globalThis);
