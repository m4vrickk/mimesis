//! `WebAssembly` for page scripts, backed by Wasmi.
//!
//! One Wasmi `Store` per page script context, so memories, globals and tables can be shared between
//! instances. Safety limits: fuel metering (a runaway loop traps instead of hanging the browser),
//! a memory cap and caps on instances/memories/tables.
//!
//! Memory: `memory.buffer` is a JS `ArrayBuffer` kept in sync with the instance's linear memory. It is
//! copied into wasm memory before a call, back after it, and in both directions around every call from
//! wasm into a JS import, so both sides see each other's writes. A `memory.grow` detaches the old buffer.
//!
//! Not supported: SIMD, reference-typed imports/exports other than table `get`, `WebAssembly.Table`
//! construction, re-entering wasm from an import (throws), 64-bit memories, threads/shared memory.

use boa_engine::object::builtins::{JsArrayBuffer, JsFunction};
use boa_engine::{js_string, Context, JsBigInt, JsError, JsObject, JsResult, JsValue};
use std::cell::RefCell;
use wasmi::{
    AsContextMut, Caller, Config, Engine, Error, Extern, ExternType, Func, FuncType, Global, Linker, Memory, Module, Mutability, Store, StoreLimits, StoreLimitsBuilder, Table, TrapCode, Val, ValType,
};

const FUEL_PER_CALL: u64 = 200_000_000;
const MAX_MODULE_BYTES: usize = 64 << 20;
const MAX_MEMORY_BYTES: usize = 256 << 20;

struct HostData {
    /// Valid only while wasm runs inside a `call`: lets import trampolines reach the JS context.
    ctx: *mut Context,
    limits: StoreLimits,
    mems: Vec<Memory>,
    bufs: Vec<Option<JsObject>>,
    funcs: Vec<Func>,
    globals: Vec<Global>,
    tables: Vec<Table>,
}

struct Wasm {
    engine: Engine,
    store: Store<HostData>,
    modules: Vec<Module>,
}

thread_local! {
    static WASM: RefCell<Option<Wasm>> = const { RefCell::new(None) };
    /// A JS exception thrown by an import, rethrown unchanged once wasm unwinds.
    /// The `Caller` of the import currently running, so JS called from it can still reach the store.
    static CURRENT: std::cell::Cell<*mut ()> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    static PENDING: RefCell<Option<JsError>> = const { RefCell::new(None) };
}

fn with_wasm<R>(f: impl FnOnce(&mut Wasm) -> R) -> Result<R, String> {
    WASM.with(|w| {
        let mut w = w.try_borrow_mut().map_err(|_| "re-entrant WebAssembly call from an import is not supported".to_string())?;
        let w = w.get_or_insert_with(|| {
            let mut cfg = Config::default();
            cfg.consume_fuel(true);
            let engine = Engine::new(&cfg);
            let limits = StoreLimitsBuilder::new().memory_size(MAX_MEMORY_BYTES).instances(64).memories(32).tables(64).table_elements(200_000).trap_on_grow_failure(false).build();
            let mut store = Store::new(&engine, HostData { ctx: std::ptr::null_mut(), limits, mems: vec![], bufs: vec![], funcs: vec![], globals: vec![], tables: vec![] });
            store.limiter(|d| &mut d.limits);
            Wasm { engine, store, modules: vec![] }
        });
        Ok(f(w))
    })
}

/// Run `f` against the live store: normally the page's store, or, while an import is running (the
/// store is then in use by wasm), the `Caller` of that import.
fn with_store<R>(f: impl FnOnce(&mut wasmi::StoreContextMut<'_, HostData>) -> R) -> Result<R, String> {
    let mut f = Some(f);
    let direct = with_wasm(|w| (f.take().unwrap())(&mut w.store.as_context_mut()));
    match direct {
        Ok(r) => Ok(r),
        Err(e) => {
            let p = CURRENT.with(|c| c.get());
            if p.is_null() {
                return Err(e);
            }
            // SAFETY: set by `host_call` for exactly the time its JS callback runs; `host_call` does not
            // touch the caller meanwhile.
            let caller = unsafe { &mut *(p as *mut Caller<'static, HostData>) };
            Ok((f.take().expect("closure kept when with_wasm fails"))(&mut caller.as_context_mut()))
        }
    }
}

// ---------------------------------------------------------------------------
// results handed to JS: `[true, value]` or `[false, ErrorName, message]` / `[false, "js", value]`
// ---------------------------------------------------------------------------

fn ok(v: JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(boa_engine::object::builtins::JsArray::from_iter([JsValue::from(true), v], ctx).into())
}

fn err(kind: &str, msg: impl Into<String>, ctx: &mut Context) -> JsResult<JsValue> {
    let m: String = msg.into();
    Ok(boa_engine::object::builtins::JsArray::from_iter([JsValue::from(false), JsValue::from(boa_engine::JsString::from(kind)), JsValue::from(boa_engine::JsString::from(m.as_str()))], ctx).into())
}

fn json(s: String) -> JsValue {
    JsValue::from(boa_engine::JsString::from(s.as_str()))
}

fn bytes_arg(args: &[JsValue], i: usize) -> Option<Vec<u8>> {
    let obj = args.get(i)?.as_object()?.clone();
    let buf = JsArrayBuffer::from_object(obj).ok()?;
    let d = buf.data()?;
    Some(d.to_vec())
}

fn kind_name(t: &ExternType) -> &'static str {
    match t {
        ExternType::Func(_) => "function",
        ExternType::Global(_) => "global",
        ExternType::Memory(_) => "memory",
        ExternType::Table(_) => "table",
    }
}

fn valtype_name(t: &ValType) -> &'static str {
    match t {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
        _ => "unsupported",
    }
}

fn to_val(ty: &ValType, v: &JsValue, ctx: &mut Context) -> JsResult<Val> {
    Ok(match ty {
        ValType::I32 => Val::I32(v.to_i32(ctx)?),
        ValType::I64 => Val::I64(v.to_big_int64(ctx)?),
        ValType::F32 => Val::F32((v.to_number(ctx)? as f32).into()),
        ValType::F64 => Val::F64(v.to_number(ctx)?.into()),
        _ => return Err(boa_engine::JsNativeError::typ().with_message("unsupported WebAssembly value type").into()),
    })
}

fn from_val(v: &Val) -> JsValue {
    match v {
        Val::I32(x) => JsValue::from(*x),
        Val::I64(x) => JsBigInt::from(*x).into(),
        Val::F32(x) => JsValue::from(x.to_float() as f64),
        Val::F64(x) => JsValue::from(x.to_float()),
        _ => JsValue::null(),
    }
}

// ---------------------------------------------------------------------------
// memory <-> ArrayBuffer synchronisation
// ---------------------------------------------------------------------------

/// wasm memory -> the JS buffers (after wasm ran, or before JS runs inside an import).
fn push_to_js(c: &mut wasmi::StoreContextMut<'_, HostData>) {
    let (mems, bufs) = (c.data().mems.clone(), c.data().bufs.clone());
    for (i, (m, b)) in mems.iter().zip(bufs).enumerate() {
        let Some(obj) = b else { continue };
        let Ok(buf) = JsArrayBuffer::from_object(obj) else { continue };
        let data = m.data(&*c);
        if buf.byte_length() != data.len() {
            // grown by wasm: the old buffer is detached and a new one is made on the next `.buffer`
            let _ = buf.detach(&JsValue::undefined());
            c.data_mut().bufs[i] = None;
        } else if let Some(mut dst) = buf.data_mut() {
            dst.copy_from_slice(data);
        }
    }
}

/// JS buffers -> wasm memory (before wasm runs, or after an import returns).
fn pull_from_js(c: &mut wasmi::StoreContextMut<'_, HostData>) {
    let (mems, bufs) = (c.data().mems.clone(), c.data().bufs.clone());
    for (m, b) in mems.iter().zip(bufs) {
        let Some(obj) = b else { continue };
        let Ok(buf) = JsArrayBuffer::from_object(obj) else { continue };
        if let Some(src) = buf.data() {
            let dst = m.data_mut(&mut *c);
            if dst.len() == src.len() {
                dst.copy_from_slice(&src);
            }
        }
    }
}

/// Wasmi handles have no `PartialEq`; their `Debug` form names the entity, which is enough to dedupe.
fn same<T: std::fmt::Debug>(a: &T, b: &T) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

fn mem_index(d: &mut HostData, m: Memory) -> usize {
    match d.mems.iter().position(|x| same(x, &m)) {
        Some(i) => i,
        None => {
            d.mems.push(m);
            d.bufs.push(None);
            d.mems.len() - 1
        }
    }
}

fn func_index(d: &mut HostData, f: Func) -> usize {
    match d.funcs.iter().position(|x| same(x, &f)) {
        Some(i) => i,
        None => {
            d.funcs.push(f);
            d.funcs.len() - 1
        }
    }
}

fn global_index(d: &mut HostData, g: Global) -> usize {
    match d.globals.iter().position(|x| same(x, &g)) {
        Some(i) => i,
        None => {
            d.globals.push(g);
            d.globals.len() - 1
        }
    }
}

fn table_index(d: &mut HostData, t: Table) -> usize {
    match d.tables.iter().position(|x| same(x, &t)) {
        Some(i) => i,
        None => {
            d.tables.push(t);
            d.tables.len() - 1
        }
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn describe(t: &ExternType) -> String {
    match t {
        ExternType::Func(f) => format!(",\"params\":{},\"results\":{}", f.params().len(), f.results().len()),
        ExternType::Global(g) => format!(",\"value\":{},\"mutable\":{}", esc(valtype_name(&g.content())), g.mutability() == Mutability::Var),
        _ => String::new(),
    }
}

fn trap_message(e: &Error) -> String {
    match e.as_trap_code() {
        Some(TrapCode::OutOfFuel) => "WebAssembly execution limit exceeded (possible infinite loop)".to_string(),
        _ => e.to_string(),
    }
}

// ---------------------------------------------------------------------------
// the single native entry point: `__wasm(op, ...args)`
// ---------------------------------------------------------------------------

pub fn native(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = args.first().map(|v| v.to_string(ctx)).transpose()?.map(|s| s.to_std_string_escaped()).unwrap_or_default();
    let num = |i: usize, ctx: &mut Context| -> JsResult<f64> { args.get(i).map_or(Ok(0.0), |v| v.to_number(ctx)) };
    match op.as_str() {
        "validate" => {
            let Some(b) = bytes_arg(args, 1) else { return ok(false.into(), ctx) };
            let r = with_wasm(|w| b.len() <= MAX_MODULE_BYTES && Module::validate(&w.engine, &b).is_ok());
            ok(r.unwrap_or(false).into(), ctx)
        }
        "compile" => {
            let Some(b) = bytes_arg(args, 1) else { return err("TypeError", "argument must be a buffer source", ctx) };
            if b.len() > MAX_MODULE_BYTES {
                return err("CompileError", "module too large", ctx);
            }
            match with_wasm(|w| match Module::new(&w.engine, &b) {
                Ok(m) => {
                    let imports: Vec<String> = m.imports().map(|i| format!("{{\"module\":{},\"name\":{},\"kind\":\"{}\"{}}}", esc(i.module()), esc(i.name()), kind_name(i.ty()), describe(i.ty()))).collect();
                    let exports: Vec<String> = m.exports().map(|e| format!("{{\"name\":{},\"kind\":\"{}\"}}", esc(e.name()), kind_name(e.ty()))).collect();
                    w.modules.push(m);
                    Ok(format!("{{\"id\":{},\"imports\":[{}],\"exports\":[{}]}}", w.modules.len() - 1, imports.join(","), exports.join(",")))
                }
                Err(e) => Err(e.to_string()),
            }) {
                Ok(Ok(j)) => ok(json(j), ctx),
                Ok(Err(m)) => err("CompileError", m, ctx),
                Err(m) => err("RuntimeError", m, ctx),
            }
        }
        "instantiate" => {
            let id = num(1, ctx)? as usize;
            let spec = args.get(2).cloned().unwrap_or_default();
            instantiate(id, &spec, ctx)
        }
        "call" => call(args, ctx),
        "memNew" => {
            let (init, max) = (num(1, ctx)? as u32, num(2, ctx)?);
            let r = with_store(|c| {
                let ty = wasmi::MemoryType::new(init, if max >= 0.0 { Some(max as u32) } else { None });
                Memory::new(&mut *c, ty).map(|m| mem_index(c.data_mut(), m)).map_err(|e| e.to_string())
            });
            match r {
                Ok(Ok(i)) => ok(JsValue::from(i as i32), ctx),
                Ok(Err(m)) | Err(m) => err("RangeError", m, ctx),
            }
        }
        "memBuffer" => memory_buffer(num(1, ctx)? as usize, ctx),
        "memGrow" => {
            let (i, delta) = (num(1, ctx)? as usize, num(2, ctx)? as u64);
            let r = with_store(|c| {
                let m = *c.data().mems.get(i)?;
                pull_from_js(c);
                let old = m.grow(&mut *c, delta).ok()?;
                if let Some(o) = c.data_mut().bufs[i].take() {
                    if let Ok(b) = JsArrayBuffer::from_object(o) {
                        let _ = b.detach(&JsValue::undefined());
                    }
                }
                Some(old)
            });
            match r {
                Ok(Some(old)) => ok(JsValue::from(old as f64), ctx),
                Ok(None) => err("RangeError", "WebAssembly.Memory.grow(): failed to grow memory", ctx),
                Err(m) => err("RuntimeError", m, ctx),
            }
        }
        "memPages" => {
            let i = num(1, ctx)? as usize;
            let r = with_store(|c| c.data().mems.get(i).map(|m| m.size(&*c)));
            ok(JsValue::from(r.ok().flatten().unwrap_or(0) as f64), ctx)
        }
        "globalNew" => {
            let ty = args.get(1).map(|v| v.to_string(ctx)).transpose()?.map(|s| s.to_std_string_escaped()).unwrap_or_default();
            let vt = match ty.as_str() {
                "i32" => ValType::I32,
                "i64" => ValType::I64,
                "f32" => ValType::F32,
                "f64" => ValType::F64,
                _ => return err("TypeError", "invalid global value type", ctx),
            };
            let mutable = args.get(2).is_some_and(|v| v.to_boolean());
            let v = to_val(&vt, args.get(3).unwrap_or(&JsValue::undefined()), ctx)?;
            let r = with_store(|c| {
                let g = Global::new(&mut *c, v, if mutable { Mutability::Var } else { Mutability::Const });
                global_index(c.data_mut(), g)
            });
            match r {
                Ok(i) => ok(JsValue::from(i as i32), ctx),
                Err(m) => err("RuntimeError", m, ctx),
            }
        }
        "globalGet" => {
            let i = num(1, ctx)? as usize;
            match with_store(|c| c.data().globals.get(i).map(|g| g.get(&*c))) {
                Ok(Some(v)) => ok(from_val(&v), ctx),
                _ => err("TypeError", "invalid WebAssembly.Global", ctx),
            }
        }
        "globalSet" => {
            let i = num(1, ctx)? as usize;
            let g = with_store(|c| c.data().globals.get(i).map(|g| (*g, g.ty(&*c)))).ok().flatten();
            let Some((g, ty)) = g else { return err("TypeError", "invalid WebAssembly.Global", ctx) };
            if ty.mutability() != Mutability::Var {
                return err("TypeError", "Can't set the value of an immutable global.", ctx);
            }
            let v = to_val(&ty.content(), args.get(2).unwrap_or(&JsValue::undefined()), ctx)?;
            match with_store(|c| g.set(&mut *c, v).map_err(|e| e.to_string())) {
                Ok(Ok(())) => ok(JsValue::undefined(), ctx),
                Ok(Err(m)) | Err(m) => err("TypeError", m, ctx),
            }
        }
        "funcLen" => {
            let i = num(1, ctx)? as usize;
            let n = with_store(|c| c.data().funcs.get(i).map(|f| f.ty(&*c).params().len())).ok().flatten();
            match n {
                Some(n) => ok(JsValue::from(n as i32), ctx),
                None => err("TypeError", "invalid function", ctx),
            }
        }
        "tableLen" => {
            let i = num(1, ctx)? as usize;
            let r = with_store(|c| c.data().tables.get(i).map(|t| t.size(&*c)));
            ok(JsValue::from(r.ok().flatten().unwrap_or(0) as f64), ctx)
        }
        "tableGet" => {
            let (i, k) = (num(1, ctx)? as usize, num(2, ctx)? as u64);
            let r = with_store(|c| {
                let t = *c.data().tables.get(i)?;
                match t.get(&*c, k)? {
                    wasmi::Ref::Func(n) => Some(n.val().map(|f| func_index(c.data_mut(), *f) as i32)),
                    _ => Some(None),
                }
            });
            match r {
                Ok(Some(Some(f))) => ok(JsValue::from(f), ctx),
                Ok(Some(None)) => ok(JsValue::null(), ctx),
                _ => err("RangeError", "WebAssembly.Table.get(): invalid index", ctx),
            }
        }
        _ => err("TypeError", format!("unknown wasm op {op}"), ctx),
    }
}

fn memory_buffer(i: usize, ctx: &mut Context) -> JsResult<JsValue> {
    if let Ok(Some(Some(o))) = with_store(|c| c.data().bufs.get(i).cloned()) {
        return ok(o.into(), ctx);
    }
    let Ok(Some(data)) = with_store(|c| c.data().mems.get(i).map(|m| m.data(&*c).to_vec())) else {
        return err("TypeError", "invalid WebAssembly.Memory", ctx);
    };
    let buf = JsArrayBuffer::new(data.len(), ctx)?;
    if let Some(mut dst) = buf.data_mut() {
        dst.copy_from_slice(&data);
    }
    let obj: JsObject = buf.into();
    let _ = with_store(|c| c.data_mut().bufs[i] = Some(obj.clone()));
    ok(obj.into(), ctx)
}

fn list(v: &JsValue, ctx: &mut Context) -> JsResult<Vec<JsValue>> {
    let Some(o) = v.as_object() else { return Ok(vec![]) };
    let n = o.get(js_string!("length"), ctx)?.to_length(ctx)?;
    (0..n).map(|i| o.get(i as u32, ctx)).collect()
}

/// An import trampoline: wasm calls JS function number `h` of `__wasmHost`.
fn host_call(mut caller: Caller<'_, HostData>, h: usize, ty: &FuncType, params: &[Val], results: &mut [Val]) -> Result<(), Error> {
    let cp = caller.data().ctx;
    if cp.is_null() {
        return Err(Error::new("WebAssembly import called outside a script call"));
    }
    // SAFETY: `ctx` is set only for the duration of a synchronous wasm call made from `native`, which
    // does not touch its own `&mut Context` until that call returns.
    let ctx = unsafe { &mut *cp };
    push_to_js(&mut caller.as_context_mut());
    let prev = CURRENT.with(|c| c.replace(&mut caller as *mut Caller<'_, HostData> as *mut ()));
    let outcome = (|| -> JsResult<Vec<Val>> {
        let f = ctx.global_object().get(js_string!("__wasmHost"), ctx)?;
        let f = f.as_object().and_then(|o| JsFunction::from_object(o.clone())).ok_or_else(|| boa_engine::JsNativeError::typ().with_message("__wasmHost missing"))?;
        let a = boa_engine::object::builtins::JsArray::from_iter(params.iter().map(from_val), ctx);
        let r = f.call(&JsValue::undefined(), &[JsValue::from(h as i32), a.into()], ctx)?;
        let rt = ty.results();
        match rt.len() {
            0 => Ok(vec![]),
            1 => Ok(vec![to_val(&rt[0], &r, ctx)?]),
            _ => {
                let items = list(&r, ctx)?;
                rt.iter().enumerate().map(|(i, t)| to_val(t, items.get(i).unwrap_or(&JsValue::undefined()), ctx)).collect()
            }
        }
    })();
    CURRENT.with(|c| c.set(prev));
    match outcome {
        Ok(vals) => {
            pull_from_js(&mut caller.as_context_mut());
            for (slot, v) in results.iter_mut().zip(vals) {
                *slot = v;
            }
            Ok(())
        }
        Err(e) => {
            PENDING.with(|p| *p.borrow_mut() = Some(e));
            Err(Error::new("JavaScript exception in WebAssembly import"))
        }
    }
}

fn instantiate(id: usize, spec: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    let entries = list(spec, ctx)?;
    // [kind, a, b] per module import, in the module's import order
    let mut parsed: Vec<(String, JsValue, JsValue)> = vec![];
    for e in entries {
        let p = list(&e, ctx)?;
        let kind = p.first().map(|v| v.to_string(ctx)).transpose()?.map(|s| s.to_std_string_escaped()).unwrap_or_default();
        parsed.push((kind, p.get(1).cloned().unwrap_or_default(), p.get(2).cloned().unwrap_or_default()));
    }
    // numbers need `ctx`, so resolve them before taking the wasm borrow
    let mut nums: Vec<(f64, Option<JsValue>)> = vec![];
    for (_, a, b) in &parsed {
        nums.push((a.to_number(ctx).unwrap_or(-1.0), Some(b.clone())));
    }
    let p: *mut Context = &mut *ctx;
    let r = with_wasm(|w| -> Result<String, (&'static str, String)> {
        let module = w.modules.get(id).cloned().ok_or(("TypeError", "invalid WebAssembly.Module".to_string()))?;
        let mut linker: Linker<HostData> = Linker::new(&w.engine);
        for (n, imp) in module.imports().enumerate() {
            let (kind, _, _) = &parsed[n];
            let a = nums[n].0;
            let ext: Extern = match (kind.as_str(), imp.ty()) {
                ("function", ExternType::Func(ft)) => {
                    let (h, ty) = (a as usize, ft.clone());
                    let ty2 = ty.clone();
                    Func::new(&mut w.store, ty, move |c, params, results| host_call(c, h, &ty2, params, results)).into()
                }
                ("funcref", ExternType::Func(_)) => (*w.store.data().funcs.get(a as usize).ok_or(("LinkError", "invalid function import".to_string()))?).into(),
                ("memory", ExternType::Memory(_)) => (*w.store.data().mems.get(a as usize).ok_or(("LinkError", "invalid memory import".to_string()))?).into(),
                ("global", ExternType::Global(_)) => (*w.store.data().globals.get(a as usize).ok_or(("LinkError", "invalid global import".to_string()))?).into(),
                ("table", ExternType::Table(_)) => (*w.store.data().tables.get(a as usize).ok_or(("LinkError", "invalid table import".to_string()))?).into(),
                _ => return Err(("LinkError", format!("import {}.{}: not a compatible {}", imp.module(), imp.name(), kind_name(imp.ty())))),
            };
            linker.define(imp.module(), imp.name(), ext).map_err(|e| ("LinkError", e.to_string()))?;
        }
        w.store.data_mut().ctx = p;
        let _ = w.store.set_fuel(FUEL_PER_CALL);
        pull_from_js(&mut w.store.as_context_mut());
        let inst = linker.instantiate_and_start(&mut w.store, &module);
        push_to_js(&mut w.store.as_context_mut());
        w.store.data_mut().ctx = std::ptr::null_mut();
        let inst = inst.map_err(|e| if e.as_trap_code().is_some() { ("RuntimeError", trap_message(&e)) } else { ("LinkError", e.to_string()) })?;
        let exports: Vec<(String, Extern)> = inst.exports(&w.store).map(|e| (e.name().to_string(), e.into_extern())).collect();
        let mut out = vec![];
        for (name, ext) in exports {
            let item = match ext {
                Extern::Func(f) => {
                    let n = f.ty(&w.store).params().len();
                    format!("\"kind\":\"function\",\"id\":{},\"length\":{}", func_index(w.store.data_mut(), f), n)
                }
                Extern::Memory(m) => format!("\"kind\":\"memory\",\"id\":{}", mem_index(w.store.data_mut(), m)),
                Extern::Global(g) => format!("\"kind\":\"global\",\"id\":{}", global_index(w.store.data_mut(), g)),
                Extern::Table(t) => format!("\"kind\":\"table\",\"id\":{}", table_index(w.store.data_mut(), t)),
            };
            out.push(format!("{{\"name\":{},{}}}", esc(&name), item));
        }
        Ok(format!("[{}]", out.join(",")))
    });
    let pending = PENDING.with(|p| p.borrow_mut().take());
    if let Some(e) = pending {
        return Ok(boa_engine::object::builtins::JsArray::from_iter([JsValue::from(false), JsValue::from(js_string!("js")), e.into_opaque(ctx)?], ctx).into());
    }
    match r {
        Ok(Ok(j)) => ok(json(j), ctx),
        Ok(Err((k, m))) => err(k, m, ctx),
        Err(m) => err("RuntimeError", m, ctx),
    }
}

fn call(args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let fid = args.get(1).map_or(Ok(-1.0), |v| v.to_number(ctx))? as usize;
    let sig = with_store(|c| c.data().funcs.get(fid).map(|f| (*f, f.ty(&*c))));
    let Some((f, ty)) = sig.ok().flatten() else { return err("TypeError", "invalid exported function", ctx) };
    let mut params = vec![];
    for (i, t) in ty.params().iter().enumerate() {
        params.push(to_val(t, args.get(2 + i).unwrap_or(&JsValue::undefined()), ctx)?);
    }
    let mut results: Vec<Val> = ty.results().iter().map(|t| Val::default_for_ty(t.clone())).collect();
    let p: *mut Context = &mut *ctx;
    let r = with_wasm(|w| {
        w.store.data_mut().ctx = p;
        let _ = w.store.set_fuel(FUEL_PER_CALL);
        pull_from_js(&mut w.store.as_context_mut());
        let r = f.call(&mut w.store, &params, &mut results);
        push_to_js(&mut w.store.as_context_mut());
        w.store.data_mut().ctx = std::ptr::null_mut();
        r
    });
    if let Some(e) = PENDING.with(|p| p.borrow_mut().take()) {
        return Ok(boa_engine::object::builtins::JsArray::from_iter([JsValue::from(false), JsValue::from(js_string!("js")), e.into_opaque(ctx)?], ctx).into());
    }
    match r {
        Err(m) => err("RuntimeError", m, ctx),
        Ok(Err(e)) => err("RuntimeError", trap_message(&e), ctx),
        Ok(Ok(())) => match results.len() {
            0 => ok(JsValue::undefined(), ctx),
            1 => ok(from_val(&results[0]), ctx),
            _ => {
                let arr = boa_engine::object::builtins::JsArray::from_iter(results.iter().map(from_val), ctx);
                ok(arr.into(), ctx)
            }
        },
    }
}
