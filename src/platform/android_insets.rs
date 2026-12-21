//! Ask Android for the real system-bar and keyboard sizes instead of guessing.
//!
//! Values come from `View.getRootWindowInsets()`, so they are right for every phone, orientation,
//! navigation mode and for the on-screen keyboard (IME). The JNI code is plain Rust and compiles on
//! every platform; it is only called on Android.

use std::ffi::c_void;

use jni::errors::{Error, Result as JResult};
use jni::objects::{JObject, JValue};
use jni::{JNIEnv, JavaVM};

/// (left, top, right, bottom) in device pixels, or `None` if Android could not say.
/// `bottom` is the larger of the navigation bar and the on-screen keyboard.
pub fn system_insets(vm: *mut c_void, activity: *mut c_void) -> Option<(i32, i32, i32, i32)> {
    if vm.is_null() || activity.is_null() {
        return None;
    }
    // SAFETY: both pointers come from the Android glue and stay valid while the app runs.
    let vm = unsafe { JavaVM::from_raw(vm as *mut jni::sys::JavaVM) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { JObject::from_raw(activity as jni::sys::jobject) };
    // A local frame frees every temporary reference, so polling this does not leak.
    let result = env.with_local_frame(32, |env| read(env, &activity));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result.ok()
}

fn sdk_int(env: &mut JNIEnv) -> JResult<i32> {
    env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()
}

fn read(env: &mut JNIEnv, activity: &JObject) -> JResult<(i32, i32, i32, i32)> {
    let window = env.call_method(activity, "getWindow", "()Landroid/view/Window;", &[])?.l()?;
    let decor = env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?.l()?;
    let insets = env.call_method(&decor, "getRootWindowInsets", "()Landroid/view/WindowInsets;", &[])?.l()?;
    if insets.as_raw().is_null() {
        return Err(Error::NullPtr("root window insets not available yet"));
    }
    if sdk_int(env)? >= 30 {
        // Type masks: systemBars | displayCutout for the bars, ime for the keyboard.
        let bars = env.call_static_method("android/view/WindowInsets$Type", "systemBars", "()I", &[])?.i()?;
        let cut = env.call_static_method("android/view/WindowInsets$Type", "displayCutout", "()I", &[])?.i()?;
        let ime = env.call_static_method("android/view/WindowInsets$Type", "ime", "()I", &[])?.i()?;
        let mut rect = |env: &mut JNIEnv, mask: i32| -> JResult<(i32, i32, i32, i32)> {
            let i = env.call_method(&insets, "getInsets", "(I)Landroid/graphics/Insets;", &[JValue::Int(mask)])?.l()?;
            let mut f = |n: &str| -> JResult<i32> { env.get_field(&i, n, "I")?.i() };
            Ok((f("left")?, f("top")?, f("right")?, f("bottom")?))
        };
        let sys = rect(env, bars | cut)?;
        let kb = rect(env, ime)?;
        Ok((sys.0, sys.1, sys.2, sys.3.max(kb.3)))
    } else {
        let mut get = |name: &str| -> JResult<i32> { env.call_method(&insets, name, "()I", &[])?.i() };
        Ok((get("getSystemWindowInsetLeft")?, get("getSystemWindowInsetTop")?, get("getSystemWindowInsetRight")?, get("getSystemWindowInsetBottom")?))
    }
}
