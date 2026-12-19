(function (g) {
  const N = g.__native;
  const nodes = new Map();
  const J = (s) => JSON.parse(s);
  function wrap(id) {
    if (id < 0) return null;
    let w = nodes.get(id);
    if (!w) {
      const t = +N('nodeType', id);
      w = t === 1 ? new Element(id) : (t === 3 ? new Text(id) : new Node(id));
      nodes.set(id, w);
    }
    return w;
  }
  const unwrap = (n) => (n && n.__id !== undefined ? n.__id : -1);
  const kebab = (s) => s.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());

  class EventTarget {
    constructor() { Object.defineProperty(this, '__l', { value: {}, enumerable: false }); }
    addEventListener(t, f) { (this.__l[t] = this.__l[t] || []).push(f); }
    removeEventListener(t, f) { this.__l[t] = (this.__l[t] || []).filter((x) => x !== f); }
    dispatchEvent(ev) {
      ev.target = ev.target || this; ev.currentTarget = this;
      for (const f of (this.__l[ev.type] || []).slice()) { try { f.call(this, ev); } catch (e) { console.error(String(e)); } }
      const h = this['on' + ev.type]; if (typeof h === 'function') { try { h.call(this, ev); } catch (e) { console.error(String(e)); } }
      if (ev.bubbles && !ev.__stop && this.parentNode) this.parentNode.dispatchEvent(ev);
      return !ev.defaultPrevented;
    }
  }
  class Event {
    constructor(type, init) { this.type = type; this.bubbles = !!(init && init.bubbles); this.cancelable = !!(init && init.cancelable); this.defaultPrevented = false; }
    preventDefault() { this.defaultPrevented = true; }
    stopPropagation() { this.__stop = true; }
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
    get innerHTML() { return N('innerHTML', this.__id); }
    set innerHTML(v) { N('setInner', this.__id, String(v)); }
    get outerHTML() { return N('outerHTML', this.__id); }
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
    getBoundingClientRect() { return { x: 0, y: 0, top: 0, left: 0, width: 0, height: 0, right: 0, bottom: 0 }; }
    get clientWidth() { return 0; } get clientHeight() { return 0; }
    focus() {} blur() {} click() { this.dispatchEvent(new Event('click', { bubbles: true })); }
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
    createDocumentFragment() { return wrap(+N('createEl', 'div')); },
    getElementById(id) { return wrap(+N('byId', String(id))); },
    querySelector(s) { return this.documentElement.querySelector(s); },
    querySelectorAll(s) { return this.documentElement.querySelectorAll(s); },
    getElementsByTagName(t) { return this.querySelectorAll(t); },
    getElementsByClassName(c) { return this.documentElement.getElementsByClassName(c); },
    createEvent() { return new Event(''); },
    readyState: 'loading',
    cookie: '',
    referrer: '',
    hasFocus() { return true; },
  });
  Object.defineProperty(document, 'title', { get() { const t = wrap(+N('root', 'title')); return t ? t.textContent : ''; }, set(v) { const t = wrap(+N('root', 'title')); if (t) t.textContent = v; } });
  Object.defineProperty(document, 'URL', { get() { return g.location.href; } });
  Object.defineProperty(document, 'documentElement', { get() { return wrap(+N('root', 'html')); } });
  Object.defineProperty(document, 'body', { get() { return wrap(+N('root', 'body')); } });
  Object.defineProperty(document, 'head', { get() { return wrap(+N('root', 'head')); } });

  const logger = (lvl) => (...a) => N('log', lvl, a.map((x) => { try { return (x instanceof Error ? (x.stack || String(x)) : typeof x === 'object' ? JSON.stringify(x) : String(x)); } catch (e) { return String(x); } }).join(' '));
  g.console = { log: logger('log'), info: logger('info'), warn: logger('warn'), error: logger('error'), debug: logger('debug'), trace() {}, group() {}, groupEnd() {}, time() {}, timeEnd() {}, assert() {}, table: logger('log'), dir: logger('log') };

  // timers: run to completion after load, ordered by (time, seq)
  const timers = []; let seq = 0, tid = 0, now = 0;
  g.setTimeout = (f, ms, ...a) => { const id = ++tid; timers.push({ id, at: now + (+ms || 0), seq: seq++, f, a, rep: 0 }); return id; };
  g.setInterval = (f, ms, ...a) => { const id = ++tid; timers.push({ id, at: now + Math.max(1, +ms || 0), seq: seq++, f, a, rep: Math.max(1, +ms || 0) }); return id; };
  g.clearTimeout = g.clearInterval = (id) => { const i = timers.findIndex((t) => t.id === id); if (i >= 0) timers.splice(i, 1); };
  g.requestAnimationFrame = (f) => g.setTimeout(() => f(now), 16);
  g.cancelAnimationFrame = g.clearTimeout;
  g.queueMicrotask = (f) => Promise.resolve().then(f);
  g.__runTimers = (limitMs, maxRuns) => {
    let runs = 0;
    while (timers.length && runs < maxRuns) {
      timers.sort((a, b) => a.at - b.at || a.seq - b.seq);
      const t = timers[0];
      if (t.at > limitMs) break;
      timers.shift(); now = t.at; runs++;
      if (t.rep) { t.at = now + t.rep; t.seq = seq++; timers.push(t); }
      try { t.f(...t.a); } catch (e) { console.error('timer: ' + String(e)); }
    }
    return runs;
  };

  const loc = N('location');
  const u = new URL_(loc);
  function URL_(href) { this.href = href; const m = /^(\w+:)\/\/([^\/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/.exec(href) || []; this.protocol = m[1] || ''; this.host = this.hostname = m[2] || ''; this.pathname = m[3] || '/'; this.search = m[4] || ''; this.hash = m[5] || ''; this.origin = this.protocol + '//' + this.host; this.toString = () => this.href; }
  g.URL = g.URL || URL_;
  g.location = Object.assign(u, { assign() {}, replace() {}, reload() {} });
  g.navigator = { userAgent: N('ua'), language: 'en-US', languages: ['en-US'], platform: 'Linux', onLine: true, hardwareConcurrency: 1, cookieEnabled: false };
  g.screen = { width: +N('vw'), height: +N('vh'), availWidth: +N('vw'), availHeight: +N('vh'), colorDepth: 24 };
  g.innerWidth = +N('vw'); g.innerHeight = +N('vh'); g.devicePixelRatio = 1;
  g.history = { pushState() {}, replaceState() {}, back() {}, forward() {}, length: 1 };
  g.localStorage = (() => { const m = {}; return { getItem: (k) => (k in m ? m[k] : null), setItem: (k, v) => { m[k] = String(v); }, removeItem: (k) => { delete m[k]; }, clear: () => { for (const k in m) delete m[k]; } }; })();
  g.sessionStorage = g.localStorage;
  g.matchMedia = (q) => ({ matches: false, media: q, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} });
  g.getComputedStyle = (el) => el.style;
  g.performance = { now: () => now };
  g.fetch = () => Promise.reject(new Error('fetch is not implemented yet'));
  g.XMLHttpRequest = function () { this.open = this.send = this.setRequestHeader = () => {}; };
  g.MutationObserver = g.IntersectionObserver = g.ResizeObserver = class { observe() {} disconnect() {} unobserve() {} takeRecords() { return []; } };
  for (const n of ['HTMLIFrameElement','HTMLInputElement','HTMLTextAreaElement','HTMLSelectElement','HTMLAnchorElement','HTMLCanvasElement','HTMLImageElement','HTMLFormElement','HTMLButtonElement','HTMLOptionElement','HTMLTemplateElement','HTMLScriptElement','SVGElement','DocumentFragment','Comment','ShadowRoot','Window','Document','MessageChannel_unused']) { if (!g[n]) g[n] = class extends Element {}; }
  g.Document = class {}; g.Window = class {};
  Object.defineProperty(document, 'activeElement', { get() { return document.body; } });
  Object.defineProperty(document, 'defaultView', { get() { return g; } });
  g.window = g.self = g.top = g.parent = g.globalThis;
  g.document = document;
  g.Node = Node; g.Element = Element; g.HTMLElement = Element; g.Text = Text; g.Event = Event; g.CustomEvent = CustomEvent; g.EventTarget = EventTarget;
  for (const k of ['addEventListener', 'removeEventListener', 'dispatchEvent']) g[k] = EventTarget.prototype[k].bind(Object.assign(g.__wl = g.__wl || {}, { __l: {} }));
  g.__fire = (type) => { document.readyState = type === 'DOMContentLoaded' ? 'interactive' : 'complete'; document.dispatchEvent(new Event(type, { bubbles: true })); if (type === 'load') g.dispatchEvent(new Event('load')); };
})(globalThis);
