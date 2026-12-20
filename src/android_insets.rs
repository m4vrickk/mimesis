//! Ask Android for the real system-bar sizes (status bar, display cutout, navigation bar)
//! instead of guessing: the values come from `View.getRootWindowInsets()`, so they are right
//! for every phone, orientation and navigation mode.
//!
//! The JNI code is plain Rust and compiles on every platform; it is only called on Android.

use std::ffi::c_void;

use jni::errors::{Error, Result as JResult};
use jni::objects::JObject;
use jni::{JNIEnv, JavaVM};

/// (left, top, right, bottom) in device pixels, or `None` if Android could not say.
pub fn system_insets(vm: *mut c_void, activity: *mut c_void) -> Option<(i32, i32, i32, i32)> {
    if vm.is_null() || activity.is_null() {
        return None;
    }
    // SAFETY: both pointers come from the Android glue and stay valid while the app runs.
    let vm = unsafe { JavaVM::from_raw(vm as *mut jni::sys::JavaVM) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { JObject::from_raw(activity as jni::sys::jobject) };
    // A local frame frees every temporary reference, so polling this does not leak.
    let result = env.with_local_frame(16, |env| read(env, &activity));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result.ok()
}

fn read(env: &mut JNIEnv, activity: &JObject) -> JResult<(i32, i32, i32, i32)> {
    let window = env.call_method(activity, "getWindow", "()Landroid/view/Window;", &[])?.l()?;
    let decor = env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?.l()?;
    let insets = env.call_method(&decor, "getRootWindowInsets", "()Landroid/view/WindowInsets;", &[])?.l()?;
    if insets.as_raw().is_null() {
        return Err(Error::NullPtr("root window insets not available yet"));
    }
    let mut get = |name: &str| -> JResult<i32> { env.call_method(&insets, name, "()I", &[])?.i() };
    Ok((get("getSystemWindowInsetLeft")?, get("getSystemWindowInsetTop")?, get("getSystemWindowInsetRight")?, get("getSystemWindowInsetBottom")?))
}
