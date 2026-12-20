//! Android 存储权限：查询状态 + 申请。
//!
//! RynthV 必须直接按绝对路径读 `/sdcard` 下的声库目录，用不了 SAF，所以：
//! - 清单里 targetSdk 锁 29 并开 `requestLegacyExternalStorage`，
//!   这样 Android 10/11/12 仍是传统存储模型，授予 `READ_EXTERNAL_STORAGE`
//!   后就能读任意 `/sdcard/...`；
//! - 权限本身要靠运行时申请，这里用裸 JNI（jni-sys）调 Activity 的
//!   `checkSelfPermission` / `requestPermissions`，不依赖额外 Java 代码。

use std::ffi::{CString, c_void};

use jni_sys as sys;

const READ_STORAGE: &str = "android.permission.READ_EXTERNAL_STORAGE";

unsafe fn with_env<R>(f: impl FnOnce(*mut sys::JNIEnv, sys::jobject) -> R) -> Option<R> {
    let (vm, activity) = crate::platform::android_handles()?;
    let vm_iface = vm as sys::JavaVM;
    let iface = unsafe { &*vm_iface };
    let mut raw_env: *mut c_void = std::ptr::null_mut();
    let mut vm_slot = vm_iface;

    let get_env = iface.GetEnv?;
    let mut status = unsafe { get_env(&mut vm_slot, &mut raw_env, sys::JNI_VERSION_1_6) };
    if status != sys::JNI_OK {
        let attach = iface.AttachCurrentThread?;
        status = unsafe { attach(&mut vm_slot, &mut raw_env, std::ptr::null_mut()) };
    }
    if status != sys::JNI_OK || raw_env.is_null() {
        return None;
    }
    let env = raw_env as *mut sys::JNIEnv;
    Some(f(env, activity as sys::jobject))
}

unsafe fn table(env: *mut sys::JNIEnv) -> &'static sys::JNINativeInterface_ {
    unsafe { &**env }
}

unsafe fn clear_exception(env: *mut sys::JNIEnv) {
    let fns = unsafe { table(env) };
    if let (Some(check), Some(clear)) = (fns.ExceptionCheck, fns.ExceptionClear) {
        if unsafe { check(env) } != 0 {
            unsafe { clear(env) };
        }
    }
}

unsafe fn class_name(env: *mut sys::JNIEnv, name: &str) -> Option<sys::jclass> {
    let fns = unsafe { table(env) };
    let find = fns.FindClass?;
    let c_name = CString::new(name).ok()?;
    let class = unsafe { find(env, c_name.as_ptr()) };
    if class.is_null() {
        unsafe { clear_exception(env) };
        None
    } else {
        Some(class)
    }
}

unsafe fn method(
    env: *mut sys::JNIEnv,
    class: sys::jclass,
    name: &str,
    signature: &str,
) -> Option<sys::jmethodID> {
    let fns = unsafe { table(env) };
    let get_method = fns.GetMethodID?;
    let c_name = CString::new(name).ok()?;
    let c_sig = CString::new(signature).ok()?;
    let id = unsafe { get_method(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
    if id.is_null() {
        unsafe { clear_exception(env) };
        None
    } else {
        Some(id)
    }
}

/// 是否已授予存储读权限；查询失败一律按"未授予"处理，让界面提示用户授权。
pub fn has_storage_permission() -> bool {
    unsafe {
        with_env(|env, activity| {
            let fns = table(env);
            let (Some(get_class), Some(new_string), Some(call_int)) =
                (fns.GetObjectClass, fns.NewStringUTF, fns.CallIntMethod)
            else {
                return false;
            };
            let class = get_class(env, activity);
            if class.is_null() {
                clear_exception(env);
                return false;
            }
            let Some(mid) = method(env, class, "checkSelfPermission", "(Ljava/lang/String;)I") else {
                return false;
            };
            let Ok(permission) = CString::new(READ_STORAGE) else {
                return false;
            };
            let permission = new_string(env, permission.as_ptr());
            if permission.is_null() {
                clear_exception(env);
                return false;
            }
            let granted = call_int(env, activity, mid, permission);
            if let Some(delete) = fns.DeleteLocalRef {
                delete(env, permission);
            }
            clear_exception(env);
            granted == 0
        })
        .unwrap_or(false)
    }
}

/// Android 11+ 的「所有文件访问」是否已打开（这个权限不受 targetSdk 限制，
/// 新系统上传统存储被收紧时靠它兜底）。
pub fn has_all_files_access() -> bool {
    static CACHE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
    let cached = CACHE.load(std::sync::atomic::Ordering::Relaxed);
    if cached >= 0 {
        return cached == 1;
    }
    let value = unsafe { call_static_bool("hasAllFilesAccess") }.unwrap_or(false);
    CACHE.store(value as i8, std::sync::atomic::Ordering::Relaxed);
    value
}

/// 跳到系统的「所有文件访问」授权页。
pub fn request_all_files_access() -> Result<(), String> {
    static CACHE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
    CACHE.store(-1, std::sync::atomic::Ordering::Relaxed);
    unsafe { call_static_void("requestAllFilesAccess") }
}

/// 申请存储权限：转给 MainActivity 在主线程弹框（native 线程自己弹会被系统拒）。
pub fn request_storage_permission() -> Result<(), String> {
    unsafe { call_static_void("requestStoragePermission") }
}

/// 调一个返回 boolean 的静态方法。
unsafe fn call_static_bool(name: &str) -> Option<bool> {
    unsafe {
        with_env(|env, activity| -> Option<bool> {
            let class = {
                let get_class = table(env).GetObjectClass?;
                let class = get_class(env, activity);
                if class.is_null() {
                    clear_exception(env);
                    return None;
                }
                class
            };
            let fns = table(env);
            let get_static = fns.GetStaticMethodID?;
            let call = fns.CallStaticBooleanMethod?;
            let Ok(c_name) = CString::new(name) else {
                return None;
            };
            let Ok(c_sig) = CString::new("()Z") else {
                return None;
            };
            let id = get_static(env, class, c_name.as_ptr(), c_sig.as_ptr());
            if id.is_null() {
                clear_exception(env);
                return None;
            }
            let value = call(env, class, id) != 0;
            clear_exception(env);
            Some(value)
        })
        .flatten()
    }
}

/// 拉起系统文件管理器选目录（SAF）。结果要靠 `take_picked()` 轮询取。
pub fn pick_directory() -> Result<(), String> {
    unsafe { call_static_void("pickDirectory") }
}

/// 拉起系统文件管理器选单个文件，Java 侧会复制到缓存再回传路径。
pub fn pick_file() -> Result<(), String> {
    unsafe { call_static_void("pickFile") }
}

/// 取一次选中的文件路径（本地缓存路径），取到后清空 Java 侧字段。
pub fn take_picked_file() -> Option<Result<String, String>> {
    unsafe {
        with_env(|env, activity| -> Option<Result<String, String>> {
            let class = {
                let get_class = table(env).GetObjectClass?;
                let class = get_class(env, activity);
                if class.is_null() {
                    clear_exception(env);
                    return None;
                }
                class
            };
            let path = static_string(env, class, "pickedFilePath");
            let error = static_string(env, class, "pickError");
            let outcome = match (
                path.filter(|path| !path.is_empty()),
                error.filter(|error| !error.is_empty()),
            ) {
                (Some(path), _) => Some(Ok(path)),
                (None, Some(error)) => Some(Err(error)),
                (None, None) => None,
            };
            if outcome.is_some() {
                let _ = call_static_void_with_class(env, class, "clearPickedFile");
            }
            outcome
        })
        .flatten()
    }
}

/// 上次授权框的结果：Some(0) 已授予，Some(-1) 拒绝，None 还没结果。
pub fn permission_result() -> Option<i32> {
    unsafe {
        with_env(|env, activity| {
            let fns = table(env);
            let (Some(get_class), Some(field)) = (fns.GetObjectClass, fns.GetStaticFieldID) else {
                return None;
            };
            let class = get_class(env, activity);
            if class.is_null() {
                clear_exception(env);
                return None;
            }
            let Ok(name) = CString::new("permissionResult") else {
                return None;
            };
            let Ok(sig) = CString::new("I") else {
                return None;
            };
            let id = field(env, class, name.as_ptr(), sig.as_ptr());
            if id.is_null() {
                clear_exception(env);
                return None;
            }
            let get = fns.GetStaticIntField?;
            let value = get(env, class, id);
            clear_exception(env);
            if value < 0 { None } else { Some(value) }
        })
        .flatten()
    }
}

/// 取一次文件管理器选中的目录：有结果就连同错误一起返回，并清空 Java 侧字段。
pub fn take_picked() -> Option<Result<String, String>> {
    unsafe {
        with_env(|env, activity| -> Option<Result<String, String>> {
            let class = {
                let get_class = table(env).GetObjectClass?;
                let class = get_class(env, activity);
                if class.is_null() {
                    clear_exception(env);
                    return None;
                }
                class
            };
            let path = static_string(env, class, "pickedPath");
            let error = static_string(env, class, "pickError");
            let outcome = match (path.filter(|path| !path.is_empty()), error.filter(|e| !e.is_empty())) {
                (Some(path), _) => Some(Ok(path)),
                (None, Some(error)) => Some(Err(error)),
                (None, None) => None,
            };
            if outcome.is_some() {
                let _ = call_static_void_with_class(env, class, "clearPick");
            }
            outcome
        })
        .flatten()
    }
}

unsafe fn call_static_void(name: &str) -> Result<(), String> {
    unsafe {
        with_env(|env, activity| -> Result<(), String> {
            let get_class = table(env)
                .GetObjectClass
                .ok_or("JNI 函数表不完整")?;
            let class = get_class(env, activity);
            if class.is_null() {
                clear_exception(env);
                return Err("取不到 Activity 类".into());
            }
            call_static_void_with_class(env, class, name)
        })
        .unwrap_or_else(|| Err("拿不到 Android 上下文".into()))
    }
}

unsafe fn call_static_void_with_class(
    env: *mut sys::JNIEnv,
    class: sys::jclass,
    name: &str,
) -> Result<(), String> {
    let fns = unsafe { table(env) };
    let (Some(get_static), Some(call_static)) = (fns.GetStaticMethodID, fns.CallStaticVoidMethod)
    else {
        return Err("JNI 函数表不完整".into());
    };
    let Ok(c_name) = CString::new(name) else {
        return Err("方法名非法".into());
    };
    let Ok(c_sig) = CString::new("()V") else {
        return Err("签名非法".into());
    };
    let id = unsafe { get_static(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
    if id.is_null() {
        unsafe { clear_exception(env) };
        return Err(format!("Java 侧没有 {name}（classes.dex 没打进包？）"));
    }
    unsafe { call_static(env, class, id) };
    let failed = fns
        .ExceptionCheck
        .map(|check| unsafe { check(env) } != 0)
        .unwrap_or(false);
    if failed {
        unsafe { clear_exception(env) };
        return Err(format!("调用 {name} 抛异常"));
    }
    Ok(())
}

/// 读一个 static String 字段（读不到返回 None）。
unsafe fn static_string(env: *mut sys::JNIEnv, class: sys::jclass, name: &str) -> Option<String> {
    let fns = unsafe { table(env) };
    let field = fns.GetStaticFieldID?;
    let get_object = fns.GetStaticObjectField?;
    let to_utf = fns.GetStringUTFChars?;
    let release = fns.ReleaseStringUTFChars;

    let c_name = CString::new(name).ok()?;
    let c_sig = CString::new("Ljava/lang/String;").ok()?;
    let id = unsafe { field(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
    if id.is_null() {
        unsafe { clear_exception(env) };
        return None;
    }
    let value = unsafe { get_object(env, class, id) };
    if value.is_null() {
        unsafe { clear_exception(env) };
        return None;
    }
    let mut is_copy: sys::jboolean = 0;
    let chars = unsafe { to_utf(env, value as sys::jstring, &mut is_copy) };
    if chars.is_null() {
        unsafe { clear_exception(env) };
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(chars) }
        .to_string_lossy()
        .into_owned();
    if let Some(release) = release {
        unsafe { release(env, value as sys::jstring, chars) };
    }
    Some(text)
}

/// 把 `/sdcard` 这类软链路径解析成真实路径，方便日志和去重。
pub fn normalize(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match std::fs::canonicalize(trimmed) {
        Ok(resolved) => resolved.to_string_lossy().into_owned(),
        Err(_) => trimmed.to_string(),
    }
}

/// 诊断用：目录到底能不能读，读不了把 OS 错误带出来。
pub fn probe(path: &str) -> String {
    match std::fs::read_dir(path) {
        Ok(mut entries) => {
            let count = entries.by_ref().count();
            format!("{path} 可读，{count} 个条目")
        }
        Err(error) => format!("{path} 读不了：{error}"),
    }
}