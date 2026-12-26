// Canvas 2D (see canvas.rs for what is and is not supported)
(function (g) {
  'use strict';
  const C = (...a) => g.__canvas(...a);
  const E = g.Element.prototype;
  const hidden = (o, k, v) => Object.defineProperty(o, k, { value: v, enumerable: false, configurable: true, writable: true });
  const num = (v) => Number(v);
  const finite = (...v) => v.every((x) => Number.isFinite(x));
  const err = (name, msg) => { const e = new Error(msg); e.name = name; return e; };

  class ImageData {
    constructor(a, b, c) {
      let data, w, h;
      if (typeof a === 'number') { w = a >>> 0; h = b >>> 0; data = new Uint8ClampedArray(w * h * 4); }
      else { data = a; w = b >>> 0; h = c === undefined ? (data.length / 4 / w) >>> 0 : c >>> 0; }
      if (!w || !h) throw err('IndexSizeError', 'ImageData: width and height must be non-zero');
      Object.defineProperties(this, { width: { value: w, enumerable: true }, height: { value: h, enumerable: true }, data: { value: data, enumerable: true } });
    }
  }
  class CanvasGradient {
    constructor(id) { hidden(this, '__id', id); }
    addColorStop(offset, color) {
      offset = num(offset);
      if (!(offset >= 0 && offset <= 1)) throw err('IndexSizeError', 'CanvasGradient.addColorStop: offset must be between 0 and 1');
      if (!C('gradStop', this.__id, offset, String(color))) throw err('SyntaxError', 'CanvasGradient.addColorStop: invalid color');
    }
  }
  class CanvasPattern { constructor(id) { hidden(this, '__id', id); } setTransform() {} }

  // Path2D records commands; drawing replays them into the context's path.
  class Path2D {
    constructor(d) {
      hidden(this, '__ops', []);
      if (d instanceof Path2D) this.__ops.push(...d.__ops);
      else if (typeof d === 'string') parseSvgPath(d, this);
    }
    moveTo(x, y) { this.__ops.push(['moveTo', x, y]); }
    lineTo(x, y) { this.__ops.push(['lineTo', x, y]); }
    quadraticCurveTo(a, b, c, d) { this.__ops.push(['quadTo', a, b, c, d]); }
    bezierCurveTo(a, b, c, d, e, f) { this.__ops.push(['cubicTo', a, b, c, d, e, f]); }
    arc(x, y, r, a0, a1, ccw) { this.__ops.push(['arc', x, y, r, a0, a1, ccw ? 1 : 0]); }
    ellipse(x, y, rx, ry, rot, a0, a1, ccw) { this.__ops.push(['ellipse', x, y, rx, ry, rot, a0, a1, ccw ? 1 : 0]); }
    arcTo(a, b, c, d, r) { this.__ops.push(['arcTo', a, b, c, d, r]); }
    rect(x, y, w, h) { this.__ops.push(['rect', x, y, w, h]); }
    roundRect(x, y, w, h, r) { this.__ops.push(['roundRect', x, y, w, h, ...radii(r)]); }
    closePath() { this.__ops.push(['closePath']); }
    addPath(p) { this.__ops.push(...p.__ops); }
  }
  const radii = (r) => {
    const a = (Array.isArray(r) ? r : [r === undefined ? 0 : r]).map(num);
    return a.length === 1 ? [a[0], a[0], a[0], a[0]] : a.length === 2 ? [a[0], a[1], a[0], a[1]] : a.length === 3 ? [a[0], a[1], a[2], a[1]] : [a[0], a[1], a[2], a[3]];
  };
  // SVG path data (M L H V C S Q T Z; arcs are approximated by a straight line to their end point)
  function parseSvgPath(d, p) {
    const toks = d.match(/[a-zA-Z]|-?\d*\.?\d+(?:e[-+]?\d+)?/g) || [];
    let i = 0, cmd = '', x = 0, y = 0, sx = 0, sy = 0, cx = 0, cy = 0, last = '';
    const n = () => parseFloat(toks[i++]);
    const has = () => i < toks.length && !/^[a-zA-Z]$/.test(toks[i]);
    while (i < toks.length) {
      if (/^[a-zA-Z]$/.test(toks[i])) cmd = toks[i++];
      else if (cmd === 'M') cmd = 'L'; else if (cmd === 'm') cmd = 'l';
      const rel = cmd === cmd.toLowerCase(), C0 = cmd.toUpperCase(), ox = rel ? x : 0, oy = rel ? y : 0;
      switch (C0) {
        case 'M': x = ox + n(); y = oy + n(); sx = x; sy = y; p.moveTo(x, y); break;
        case 'L': x = ox + n(); y = oy + n(); p.lineTo(x, y); break;
        case 'H': x = ox + n(); p.lineTo(x, y); break;
        case 'V': y = oy + n(); p.lineTo(x, y); break;
        case 'C': { const a = ox + n(), b = oy + n(), c = ox + n(), dd = oy + n(); x = ox + n(); y = oy + n(); p.bezierCurveTo(a, b, c, dd, x, y); cx = c; cy = dd; break; }
        case 'S': { const a = /[CS]/.test(last) ? 2 * x - cx : x, b = /[CS]/.test(last) ? 2 * y - cy : y, c = ox + n(), dd = oy + n(); x = ox + n(); y = oy + n(); p.bezierCurveTo(a, b, c, dd, x, y); cx = c; cy = dd; break; }
        case 'Q': { const a = ox + n(), b = oy + n(); x = ox + n(); y = oy + n(); p.quadraticCurveTo(a, b, x, y); cx = a; cy = b; break; }
        case 'T': { const a = /[QT]/.test(last) ? 2 * x - cx : x, b = /[QT]/.test(last) ? 2 * y - cy : y; x = ox + n(); y = oy + n(); p.quadraticCurveTo(a, b, x, y); cx = a; cy = b; break; }
        case 'A': { n(); n(); n(); n(); n(); x = ox + n(); y = oy + n(); p.lineTo(x, y); break; }
        case 'Z': p.closePath(); x = sx; y = sy; break;
        default: return;
      }
      last = C0;
      if (C0 === 'Z' && !has()) continue;
    }
  }
  const replay = (id, ops) => { for (const o of ops) C(o[0], id, ...o.slice(1)); };

  const COMPOSITE = ['source-over', 'source-in', 'source-out', 'source-atop', 'destination-over', 'destination-in', 'destination-out', 'destination-atop', 'lighter', 'copy', 'xor', 'multiply', 'screen', 'overlay', 'darken', 'lighten', 'color-dodge', 'color-burn', 'hard-light', 'soft-light', 'difference', 'exclusion', 'hue', 'saturation', 'color', 'luminosity'];
  const defaults = () => ({ fillStyle: '#000000', strokeStyle: '#000000', lineWidth: 1, lineCap: 'butt', lineJoin: 'miter', miterLimit: 10, lineDash: [], lineDashOffset: 0, globalAlpha: 1, globalCompositeOperation: 'source-over', font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic', direction: 'ltr', imageSmoothingEnabled: true, imageSmoothingQuality: 'low', shadowBlur: 0, shadowColor: 'rgba(0, 0, 0, 0)', shadowOffsetX: 0, shadowOffsetY: 0, filter: 'none' });

  class CanvasRenderingContext2D {
    constructor(canvas) { hidden(this, 'canvas', canvas); hidden(this, '__s', defaults()); hidden(this, '__stack', []); }
    get __id() { return this.canvas.__id; }
    // ----- state
    save() { C('save', this.__id); this.__stack.push({ ...this.__s, lineDash: this.__s.lineDash.slice() }); }
    restore() { if (this.__stack.length) { C('restore', this.__id); this.__s = this.__stack.pop(); } }
    reset() { initCanvas(this.canvas); this.__s = defaults(); this.__stack = []; }
    isContextLost() { return false; }
    getContextAttributes() { return { alpha: true, desynchronized: false, colorSpace: 'srgb', willReadFrequently: false }; }
    // ----- styles
    get fillStyle() { return this.__s.fillStyle; } set fillStyle(v) { this.__style('fillStyle', v); }
    get strokeStyle() { return this.__s.strokeStyle; } set strokeStyle(v) { this.__style('strokeStyle', v); }
    __style(k, v) {
      if (v instanceof CanvasGradient || v instanceof CanvasPattern) { C(k, this.__id, 'grad', String(v.__id)); this.__s[k] = v; return; }
      const norm = C('color', 0, String(v));
      if (norm === null) return; // invalid colours are ignored
      C(k, this.__id, 'color', norm);
      this.__s[k] = norm;
    }
    get lineWidth() { return this.__s.lineWidth; } set lineWidth(v) { v = num(v); if (v > 0 && finite(v)) { this.__s.lineWidth = v; C('lineWidth', this.__id, v); } }
    get lineCap() { return this.__s.lineCap; } set lineCap(v) { if (['butt', 'round', 'square'].includes(v)) { this.__s.lineCap = v; C('lineCap', this.__id, v); } }
    get lineJoin() { return this.__s.lineJoin; } set lineJoin(v) { if (['round', 'bevel', 'miter'].includes(v)) { this.__s.lineJoin = v; C('lineJoin', this.__id, v); } }
    get miterLimit() { return this.__s.miterLimit; } set miterLimit(v) { v = num(v); if (v > 0 && finite(v)) { this.__s.miterLimit = v; C('miterLimit', this.__id, v); } }
    get lineDashOffset() { return this.__s.lineDashOffset; } set lineDashOffset(v) { v = num(v); if (finite(v)) { this.__s.lineDashOffset = v; C('lineDashOffset', this.__id, v); } }
    setLineDash(a) { const d = Array.from(a, num); if (d.every((x) => x >= 0 && finite(x))) { this.__s.lineDash = d.length % 2 ? d.concat(d) : d; C('lineDash', this.__id, d.join(',')); } }
    getLineDash() { return this.__s.lineDash.slice(); }
    get globalAlpha() { return this.__s.globalAlpha; } set globalAlpha(v) { v = num(v); if (v >= 0 && v <= 1) { this.__s.globalAlpha = v; C('alpha', this.__id, v); } }
    get globalCompositeOperation() { return this.__s.globalCompositeOperation; } set globalCompositeOperation(v) { if (COMPOSITE.includes(v)) { this.__s.globalCompositeOperation = v; C('composite', this.__id, v); } }
    get imageSmoothingEnabled() { return this.__s.imageSmoothingEnabled; } set imageSmoothingEnabled(v) { this.__s.imageSmoothingEnabled = !!v; C('smoothing', this.__id, v ? 1 : 0); }
    get imageSmoothingQuality() { return this.__s.imageSmoothingQuality; } set imageSmoothingQuality(v) { if (['low', 'medium', 'high'].includes(v)) this.__s.imageSmoothingQuality = v; }
    // shadows and filters are stored but not rendered
    get shadowBlur() { return this.__s.shadowBlur; } set shadowBlur(v) { this.__s.shadowBlur = num(v) || 0; }
    get shadowColor() { return this.__s.shadowColor; } set shadowColor(v) { const n = C('color', 0, String(v)); if (n !== null) this.__s.shadowColor = n; }
    get shadowOffsetX() { return this.__s.shadowOffsetX; } set shadowOffsetX(v) { this.__s.shadowOffsetX = num(v) || 0; }
    get shadowOffsetY() { return this.__s.shadowOffsetY; } set shadowOffsetY(v) { this.__s.shadowOffsetY = num(v) || 0; }
    get filter() { return this.__s.filter; } set filter(v) {}
    // ----- text styles
    get font() { return this.__s.font; } set font(v) { if (C('font', this.__id, String(v))) this.__s.font = String(v).trim().replace(/\s+/g, ' '); }
    get textAlign() { return this.__s.textAlign; } set textAlign(v) { if (['start', 'end', 'left', 'right', 'center'].includes(v)) { this.__s.textAlign = v; C('textAlign', this.__id, v); } }
    get textBaseline() { return this.__s.textBaseline; } set textBaseline(v) { if (['top', 'hanging', 'middle', 'alphabetic', 'ideographic', 'bottom'].includes(v)) { this.__s.textBaseline = v; C('textBaseline', this.__id, v); } }
    get direction() { return this.__s.direction; } set direction(v) { if (['ltr', 'rtl', 'inherit'].includes(v)) this.__s.direction = v; }
    // ----- transforms
    __t(a, b, c, d, e, f) { if (finite(a, b, c, d, e, f)) C('transform', this.__id, a, b, c, d, e, f); }
    scale(x, y) { this.__t(num(x), 0, 0, num(y), 0, 0); }
    rotate(r) { r = num(r); this.__t(Math.cos(r), Math.sin(r), -Math.sin(r), Math.cos(r), 0, 0); }
    translate(x, y) { this.__t(1, 0, 0, 1, num(x), num(y)); }
    transform(a, b, c, d, e, f) { this.__t(num(a), num(b), num(c), num(d), num(e), num(f)); }
    setTransform(a, b, c, d, e, f) {
      if (a && typeof a === 'object') { ({ a, b, c, d, e, f } = a); }
      a = num(a); b = num(b); c = num(c); d = num(d); e = num(e); f = num(f);
      if (finite(a, b, c, d, e, f)) C('setTransform', this.__id, a, b, c, d, e, f);
    }
    resetTransform() { C('setTransform', this.__id, 1, 0, 0, 1, 0, 0); }
    getTransform() {
      const [a, b, c, d, e, f] = JSON.parse(C('getTransform', this.__id));
      return typeof g.DOMMatrix === 'function' ? new g.DOMMatrix([a, b, c, d, e, f]) : { a, b, c, d, e, f, is2D: true, isIdentity: a === 1 && b === 0 && c === 0 && d === 1 && e === 0 && f === 0 };
    }
    // ----- paths
    beginPath() { C('beginPath', this.__id); }
    closePath() { C('closePath', this.__id); }
    moveTo(x, y) { x = num(x); y = num(y); if (finite(x, y)) C('moveTo', this.__id, x, y); }
    lineTo(x, y) { x = num(x); y = num(y); if (finite(x, y)) C('lineTo', this.__id, x, y); }
    quadraticCurveTo(a, b, c, d) { if (finite(a = num(a), b = num(b), c = num(c), d = num(d))) C('quadTo', this.__id, a, b, c, d); }
    bezierCurveTo(a, b, c, d, e, f) { if (finite(a = num(a), b = num(b), c = num(c), d = num(d), e = num(e), f = num(f))) C('cubicTo', this.__id, a, b, c, d, e, f); }
    arc(x, y, r, a0, a1, ccw) { x = num(x); y = num(y); r = num(r); a0 = num(a0); a1 = num(a1); if (!finite(x, y, r, a0, a1)) return; if (r < 0) throw err('IndexSizeError', 'CanvasRenderingContext2D.arc: negative radius'); C('arc', this.__id, x, y, r, a0, a1, ccw ? 1 : 0); }
    ellipse(x, y, rx, ry, rot, a0, a1, ccw) { x = num(x); y = num(y); rx = num(rx); ry = num(ry); rot = num(rot); a0 = num(a0); a1 = num(a1); if (!finite(x, y, rx, ry, rot, a0, a1)) return; if (rx < 0 || ry < 0) throw err('IndexSizeError', 'CanvasRenderingContext2D.ellipse: negative radius'); C('ellipse', this.__id, x, y, rx, ry, rot, a0, a1, ccw ? 1 : 0); }
    arcTo(a, b, c, d, r) { if (finite(a = num(a), b = num(b), c = num(c), d = num(d), r = num(r))) { if (r < 0) throw err('IndexSizeError', 'CanvasRenderingContext2D.arcTo: negative radius'); C('arcTo', this.__id, a, b, c, d, r); } }
    rect(x, y, w, h) { if (finite(x = num(x), y = num(y), w = num(w), h = num(h))) C('rect', this.__id, x, y, w, h); }
    roundRect(x, y, w, h, r) { if (finite(x = num(x), y = num(y), w = num(w), h = num(h))) C('roundRect', this.__id, x, y, w, h, ...radii(r)); }
    __with(path, f) { if (path instanceof Path2D) { C('pathPush', this.__id); C('beginPath', this.__id); replay(this.__id, path.__ops); f(); C('pathPop', this.__id); } else f(); }
    fill(a, b) { const p = a instanceof Path2D ? a : null, rule = (p ? b : a) || 'nonzero'; this.__with(p, () => C('fill', this.__id, rule)); }
    stroke(p) { this.__with(p, () => C('stroke', this.__id)); }
    clip(a, b) { const p = a instanceof Path2D ? a : null, rule = (p ? b : a) || 'nonzero'; this.__with(p, () => C('clip', this.__id, rule)); }
    isPointInPath(a, b, c, d) {
      const p = a instanceof Path2D ? a : null; const [x, y, rule] = p ? [b, c, d] : [a, b, c];
      let r = false; this.__with(p, () => { r = C('isPointInPath', this.__id, rule || 'nonzero', num(x), num(y)); }); return r;
    }
    isPointInStroke() { throw err('NotSupportedError', 'isPointInStroke is not supported'); }
    // ----- drawing
    fillRect(x, y, w, h) { if (finite(x = num(x), y = num(y), w = num(w), h = num(h))) C('fillRect', this.__id, x, y, w, h); }
    strokeRect(x, y, w, h) { if (finite(x = num(x), y = num(y), w = num(w), h = num(h))) C('strokeRect', this.__id, x, y, w, h); }
    clearRect(x, y, w, h) { if (finite(x = num(x), y = num(y), w = num(w), h = num(h))) C('clearRect', this.__id, x, y, w, h); }
    fillText(t, x, y, m) { x = num(x); y = num(y); if (finite(x, y)) C('fillText', this.__id, String(t), x, y, m === undefined ? 0 : num(m)); }
    strokeText(t, x, y, m) { x = num(x); y = num(y); if (finite(x, y)) C('strokeText', this.__id, String(t), x, y, m === undefined ? 0 : num(m)); }
    measureText(t) {
      const [w, asc, desc] = JSON.parse(C('measureText', this.__id, String(t)));
      const left = this.__s.textAlign === 'center' ? w / 2 : this.__s.textAlign === 'right' || this.__s.textAlign === 'end' ? w : 0;
      return { width: w, actualBoundingBoxLeft: left, actualBoundingBoxRight: w - left, actualBoundingBoxAscent: asc, actualBoundingBoxDescent: desc, fontBoundingBoxAscent: asc, fontBoundingBoxDescent: desc, emHeightAscent: asc, emHeightDescent: desc };
    }
    createLinearGradient(x0, y0, x1, y1) { return new CanvasGradient(C('gradLinear', 0, num(x0), num(y0), num(x1), num(y1))); }
    createRadialGradient(x0, y0, r0, x1, y1, r1) { if (num(r0) < 0 || num(r1) < 0) throw err('IndexSizeError', 'createRadialGradient: negative radius'); return new CanvasGradient(C('gradRadial', 0, num(x0), num(y0), num(r0), num(x1), num(y1), num(r1))); }
    createConicGradient() { throw err('NotSupportedError', 'createConicGradient is not supported'); }
    createPattern(img, rep) {
      const s = srcOf(img); if (!s) return null;
      const id = C('pattern', 0, s[0], s[1], rep === null || rep === undefined ? 'repeat' : String(rep));
      return id < 0 ? null : new CanvasPattern(id);
    }
    drawImage(img, ...a) {
      const s = srcOf(img); if (!s) throw new TypeError('CanvasRenderingContext2D.drawImage: invalid image source');
      a = a.map(num); let sx = 0, sy = 0, sw = -1, sh = -1, dx, dy, dw = -1, dh = -1;
      if (a.length === 2) [dx, dy] = a; else if (a.length === 4) [dx, dy, dw, dh] = a; else if (a.length === 8) [sx, sy, sw, sh, dx, dy, dw, dh] = a;
      else throw new TypeError('CanvasRenderingContext2D.drawImage: invalid number of arguments');
      if (finite(sx, sy, sw, sh, dx, dy, dw, dh)) C('drawImage', this.__id, s[0], s[1], sx, sy, sw, sh, dx, dy, dw, dh);
    }
    createImageData(a, b) { return a instanceof ImageData ? new ImageData(a.width, a.height) : new ImageData(a, b); }
    getImageData(x, y, w, h) {
      x = num(x) | 0; y = num(y) | 0; w = num(w) | 0; h = num(h) | 0;
      if (!w || !h) throw err('IndexSizeError', 'getImageData: width and height must be non-zero');
      if (w < 0) { x += w; w = -w; } if (h < 0) { y += h; h = -h; }
      return new ImageData(new Uint8ClampedArray(C('getImageData', this.__id, x, y, w, h)), w, h);
    }
    putImageData(img, dx, dy, rx = 0, ry = 0, rw = img.width, rh = img.height) {
      const d = img.data, buf = d.buffer.slice(d.byteOffset, d.byteOffset + d.byteLength);
      C('putImageData', this.__id, buf, img.width, img.height, num(dx) | 0, num(dy) | 0, num(rx) | 0, num(ry) | 0, num(rw) | 0, num(rh) | 0);
    }
    drawFocusIfNeeded() {}
  }

  // source of a drawImage/createPattern: a canvas, a loaded <img> or an ImageBitmap wrapping one
  function srcOf(img) {
    if (img && img.__bitmap) img = img.__bitmap;
    if (img && img.localName === 'canvas') return ['canvas', String(img.__id)];
    if (img && img.localName === 'img') {
      const s = img.getAttribute('src'); if (!s) return null;
      try { return ['image', new g.URL(s, g.location.href).href]; } catch (e) { return null; }
    }
    return null;
  }

  const dims = (c) => [Math.max(0, parseInt(c.getAttribute('width'), 10) || 300), Math.max(0, parseInt(c.getAttribute('height'), 10) || 150)];
  function initCanvas(c) { const [w, h] = dims(c); return C('init', c.__id, w, h); }

  Object.defineProperty(E, 'getContext', {
    configurable: true, writable: true,
    value: function getContext(type) {
      if (this.localName !== 'canvas') return undefined;
      if (type !== '2d') return null; // WebGL, bitmaprenderer and friends are not available
      if (!this.__ctx) { if (!initCanvas(this)) return null; hidden(this, '__ctx', new CanvasRenderingContext2D(this)); }
      return this.__ctx;
    },
  });
  const ensure = (c) => { if (!c.__ctx) c.getContext('2d'); };
  Object.defineProperty(E, 'toDataURL', { configurable: true, writable: true, value: function (type, q) { ensure(this); return this.__ctx ? C('toDataURL', this.__id, type === undefined ? 'image/png' : String(type), q === undefined ? -1 : num(q)) : 'data:,'; } });
  Object.defineProperty(E, 'toBlob', {
    configurable: true, writable: true,
    value: function (cb, type, q) {
      ensure(this);
      const mime = type === 'image/jpeg' ? 'image/jpeg' : 'image/png', buf = this.__ctx ? C('toBytes', this.__id, mime, q === undefined ? -1 : num(q)) : new ArrayBuffer(0);
      g.setTimeout(() => cb(new g.Blob([new Uint8Array(buf)], { type: mime })), 0);
    },
  });
  for (const k of ['width', 'height']) {
    const prev = Object.getOwnPropertyDescriptor(E, k);
    Object.defineProperty(E, k, {
      configurable: true,
      get() { if (this.localName === 'canvas') return dims(this)[k === 'width' ? 0 : 1]; return prev && prev.get ? prev.get.call(this) : (parseInt(this.getAttribute(k), 10) || 0); },
      set(v) {
        if (this.localName === 'canvas') { this.setAttribute(k, String(Math.max(0, Math.trunc(num(v)) || 0))); if (this.__ctx) { initCanvas(this); this.__ctx.__s = defaults(); this.__ctx.__stack = []; } return; }
        if (prev && prev.set) prev.set.call(this, v); else this.setAttribute(k, String(v));
      },
    });
  }
  g.createImageBitmap = async (src) => { if (!srcOf(src)) throw new TypeError('createImageBitmap: unsupported source'); return { __bitmap: src, width: src.width, height: src.height, close() {} }; };
  for (const [k, v] of Object.entries({ ImageData, CanvasGradient, CanvasPattern, Path2D, CanvasRenderingContext2D })) Object.defineProperty(g, k, { value: v, writable: true, configurable: true, enumerable: false });
})(globalThis);
