// WebAssembly, backed by Wasmi (see wasm.rs for what is and is not supported).
(function (g) {
  'use strict';
  const W = (...a) => g.__wasm(...a);
  class CompileError extends Error { constructor(m) { super(m); this.name = 'CompileError'; } }
  class LinkError extends Error { constructor(m) { super(m); this.name = 'LinkError'; } }
  class RuntimeError extends Error { constructor(m) { super(m); this.name = 'RuntimeError'; } }
  const errs = { CompileError, LinkError, RuntimeError, TypeError, RangeError };
  // native replies are [true, value] or [false, ErrorName, message]; [false, 'js', value] rethrows a JS exception
  const unwrap = (r) => {
    if (r[0]) return r[1];
    if (r[1] === 'js') throw r[2];
    throw new (errs[r[1]] || Error)(r[2]);
  };
  const toBuffer = (src) => {
    let u8;
    if (src instanceof ArrayBuffer) u8 = new Uint8Array(src);
    else if (ArrayBuffer.isView(src)) u8 = new Uint8Array(src.buffer, src.byteOffset, src.byteLength);
    else throw new TypeError('WebAssembly: argument must be a buffer source');
    return u8.byteOffset === 0 && u8.byteLength === u8.buffer.byteLength ? u8.buffer : u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);
  };
  const hidden = (o, k, v) => Object.defineProperty(o, k, { value: v, enumerable: false, configurable: true });

  // wasm -> JS imports go through this table
  const HOST = [];
  g.__wasmHost = (i, args) => HOST[i](...args);

  const FUNCS = new Map(), MEMS = new Map(), GLOBALS = new Map(), TABLES = new Map();
  const funcWrapper = (id, length) => {
    let f = FUNCS.get(id);
    if (!f) {
      f = function (...args) { return unwrap(W('call', id, ...args)); };
      Object.defineProperty(f, 'length', { value: length === undefined ? unwrap(W('funcLen', id)) : length });
      Object.defineProperty(f, 'name', { value: String(id) });
      hidden(f, '__wasmFunc', id);
      FUNCS.set(id, f);
    }
    return f;
  };

  class Module {
    constructor(bytes) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Module must be called with 'new'");
      const info = JSON.parse(unwrap(W('compile', toBuffer(bytes))));
      hidden(this, '__id', info.id);
      hidden(this, '__info', info);
    }
    static imports(m) { return m.__info.imports.map(({ module, name, kind }) => ({ module, name, kind })); }
    static exports(m) { return m.__info.exports.map(({ name, kind }) => ({ name, kind })); }
    static customSections() { throw new TypeError('WebAssembly.Module.customSections is not supported'); }
  }

  class Memory {
    constructor(desc) {
      if (desc && desc.__wrap !== undefined) { hidden(this, '__id', desc.__wrap); return; }
      if (!desc || desc.initial === undefined) throw new TypeError("WebAssembly.Memory(): Property 'initial' is required");
      hidden(this, '__id', unwrap(W('memNew', desc.initial >>> 0, desc.maximum === undefined ? -1 : desc.maximum >>> 0)));
      MEMS.set(this.__id, this);
    }
    get buffer() { return unwrap(W('memBuffer', this.__id)); }
    grow(delta) { return unwrap(W('memGrow', this.__id, delta >>> 0)); }
  }
  const wrapMemory = (id) => { let m = MEMS.get(id); if (!m) { m = new Memory({ __wrap: id }); MEMS.set(id, m); } return m; };

  class Global {
    constructor(desc, v) {
      if (desc && desc.__wrap !== undefined) { hidden(this, '__id', desc.__wrap); return; }
      if (!desc || !['i32', 'i64', 'f32', 'f64'].includes(desc.value)) throw new TypeError("WebAssembly.Global(): Descriptor property 'value' must be 'i32', 'i64', 'f32' or 'f64'");
      const init = v === undefined ? (desc.value === 'i64' ? 0n : 0) : v;
      hidden(this, '__id', unwrap(W('globalNew', desc.value, !!desc.mutable, init)));
      GLOBALS.set(this.__id, this);
    }
    get value() { return unwrap(W('globalGet', this.__id)); }
    set value(v) { unwrap(W('globalSet', this.__id, v)); }
    valueOf() { return this.value; }
  }
  const wrapGlobal = (id) => { let x = GLOBALS.get(id); if (!x) { x = new Global({ __wrap: id }); GLOBALS.set(id, x); } return x; };

  class Table {
    constructor(desc) {
      if (!desc || desc.__wrap === undefined) throw new TypeError('WebAssembly.Table construction is not supported; only exported tables can be used');
      hidden(this, '__id', desc.__wrap);
    }
    get length() { return unwrap(W('tableLen', this.__id)); }
    get(i) { const f = unwrap(W('tableGet', this.__id, i >>> 0)); return f === null ? null : funcWrapper(f); }
    set() { throw new TypeError('WebAssembly.Table.set is not supported'); }
    grow() { throw new TypeError('WebAssembly.Table.grow is not supported'); }
  }
  const wrapTable = (id) => { let x = TABLES.get(id); if (!x) { x = new Table({ __wrap: id }); TABLES.set(id, x); } return x; };

  class Instance {
    constructor(module, imports) {
      if (!(module instanceof Module)) throw new TypeError('WebAssembly.Instance(): Argument 0 must be a WebAssembly.Module');
      const list = module.__info.imports, spec = [];
      if (list.length && (imports === null || (typeof imports !== 'object' && typeof imports !== 'function'))) throw new TypeError('WebAssembly.Instance(): Imports argument must be present and must be an object');
      list.forEach((imp, n) => {
        const ns = imports[imp.module];
        const where = `WebAssembly.Instance(): Import #${n} "${imp.module}"`;
        if (ns === null || (typeof ns !== 'object' && typeof ns !== 'function')) throw new TypeError(`${where}: module is not an object or function`);
        const v = ns[imp.name];
        const bad = (what) => new LinkError(`${where} "${imp.name}": ${what}`);
        if (imp.kind === 'function') {
          if (typeof v !== 'function') throw bad('function import requires a callable');
          if (v.__wasmFunc !== undefined) spec.push(['funcref', v.__wasmFunc]);
          else { HOST.push(v); spec.push(['function', HOST.length - 1]); }
        } else if (imp.kind === 'memory') {
          if (!(v instanceof Memory)) throw bad('memory import must be a WebAssembly.Memory object');
          spec.push(['memory', v.__id]);
        } else if (imp.kind === 'global') {
          if (v instanceof Global) spec.push(['global', v.__id]);
          else if (!imp.mutable && (typeof v === 'number' || typeof v === 'bigint')) spec.push(['global', new Global({ value: imp.value, mutable: false }, v).__id]);
          else throw bad('global import must be a number, bigint or WebAssembly.Global object');
        } else if (imp.kind === 'table') {
          if (!(v instanceof Table)) throw bad('table import requires a WebAssembly.Table');
          spec.push(['table', v.__id]);
        }
      });
      const exports = Object.create(null);
      for (const e of JSON.parse(unwrap(W('instantiate', module.__id, spec)))) {
        exports[e.name] = e.kind === 'function' ? funcWrapper(e.id, e.length) : e.kind === 'memory' ? wrapMemory(e.id) : e.kind === 'global' ? wrapGlobal(e.id) : wrapTable(e.id);
      }
      hidden(this, '__exports', Object.freeze(exports));
    }
    get exports() { return this.__exports; }
  }

  const bytesOrModule = async (src, imports) => {
    if (src instanceof Module) return new Instance(src, imports);
    const module = new Module(src);
    return { module, instance: new Instance(module, imports) };
  };
  const WA = {
    Module, Instance, Memory, Global, Table, CompileError, LinkError, RuntimeError,
    validate(bytes) { return unwrap(W('validate', toBuffer(bytes))); },
    compile: async (bytes) => new Module(bytes),
    instantiate: (src, imports) => bytesOrModule(src, imports),
    compileStreaming: async (resp) => new Module(await (await resp).arrayBuffer()),
    instantiateStreaming: async (resp, imports) => bytesOrModule(await (await resp).arrayBuffer(), imports),
  };
  Object.defineProperty(WA, Symbol.toStringTag, { value: 'WebAssembly' });
  Object.defineProperty(g, 'WebAssembly', { value: WA, writable: true, configurable: true, enumerable: false });
})(globalThis);
