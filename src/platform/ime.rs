//! 系统输入法桥：调用 Java 侧那个「看不见的 EditText」，把系统键盘请出来。
//!
//! NativeActivity 自己弹不出软键盘（也没有可聚焦的 View），所以在 MainActivity
//! 里挂了一个 1dp 的透明 EditText 专门接输入法；这里只负责：
//! 打开 / 写回文本 / 关闭 / 轮询当前文字与「完成」状态。

#[cfg(target_os = "android")]
mod imp {
    use std::{
        ffi::{CString, c_void},
        sync::atomic::{AtomicBool, AtomicU32, Ordering},
    };

    use jni_sys as sys;

    use super::Event;

    /// 一个结果只能被取走一次（Java 侧的 imeFinished 会一直为 true 直到下次打开）。
    static SEEN: AtomicBool = AtomicBool::new(false);

    unsafe fn with_env<R>(f: impl FnOnce(*mut sys::JNIEnv, sys::jobject) -> R) -> Option<R> {
        // 优先用启动时从 AndroidApp 里取到的指针（ndk-context 在某些 ROM 上没初始化）。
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
        Some(f(raw_env as *mut sys::JNIEnv, activity as sys::jobject))
    }

    unsafe fn table(env: *mut sys::JNIEnv) -> &'static sys::JNINativeInterface_ {
        unsafe { &**env }
    }

    unsafe fn clear_exception(env: *mut sys::JNIEnv) {
        let fns = unsafe { table(env) };
        if let (Some(check), Some(clear)) = (fns.ExceptionCheck, fns.ExceptionClear)
            && unsafe { check(env) } != 0
        {
            unsafe { clear(env) };
        }
    }

    unsafe fn activity_class(env: *mut sys::JNIEnv, activity: sys::jobject) -> Option<sys::jclass> {
        let get_class = unsafe { table(env) }.GetObjectClass?;
        let class = unsafe { get_class(env, activity) };
        if class.is_null() {
            unsafe { clear_exception(env) };
            None
        } else {
            Some(class)
        }
    }

    /// 调一个 `(Ljava/lang/String;)V` 的静态方法。
    unsafe fn call_with_string(
        env: *mut sys::JNIEnv,
        class: sys::jclass,
        name: &str,
        value: &str,
    ) -> Result<(), String> {
        let fns = unsafe { table(env) };
        let (Some(get_static), Some(new_string), Some(call)) = (
            fns.GetStaticMethodID,
            fns.NewStringUTF,
            fns.CallStaticVoidMethod,
        ) else {
            return Err("JNI 函数表不完整".into());
        };
        let Ok(c_name) = CString::new(name) else {
            return Err("方法名非法".into());
        };
        let Ok(c_sig) = CString::new("(Ljava/lang/String;)V") else {
            return Err("签名非法".into());
        };
        let id = unsafe { get_static(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
        if id.is_null() {
            unsafe { clear_exception(env) };
            return Err(format!("Java 侧没有 {name}（classes.dex 没打进包？）"));
        }
        let Ok(text) = CString::new(value) else {
            return Err("文本里有 NUL".into());
        };
        let argument = unsafe { new_string(env, text.as_ptr()) };
        if argument.is_null() {
            unsafe { clear_exception(env) };
            return Err("构造字符串失败".into());
        }
        unsafe { call(env, class, id, argument) };
        if let Some(delete) = fns.DeleteLocalRef {
            unsafe { delete(env, argument) };
        }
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

    unsafe fn call_void(env: *mut sys::JNIEnv, class: sys::jclass, name: &str) -> Result<(), String> {
        let fns = unsafe { table(env) };
        let (Some(get_static), Some(call)) = (fns.GetStaticMethodID, fns.CallStaticVoidMethod) else {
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
        unsafe { call(env, class, id) };
        if fns
            .ExceptionCheck
            .map(|check| unsafe { check(env) } != 0)
            .unwrap_or(false)
        {
            unsafe { clear_exception(env) };
            return Err(format!("调用 {name} 抛异常"));
        }
        Ok(())
    }

    unsafe fn read_string(env: *mut sys::JNIEnv, class: sys::jclass, name: &str) -> String {
        let fns = unsafe { table(env) };
        let (Some(field), Some(get_object), Some(to_utf)) = (
            fns.GetStaticFieldID,
            fns.GetStaticObjectField,
            fns.GetStringUTFChars,
        ) else {
            return String::new();
        };
        let (Ok(c_name), Ok(c_sig)) = (CString::new(name), CString::new("Ljava/lang/String;")) else {
            return String::new();
        };
        let id = unsafe { field(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
        if id.is_null() {
            unsafe { clear_exception(env) };
            return String::new();
        }
        let value = unsafe { get_object(env, class, id) };
        if value.is_null() {
            unsafe { clear_exception(env) };
            return String::new();
        }
        let mut is_copy: sys::jboolean = 0;
        let chars = unsafe { to_utf(env, value as sys::jstring, &mut is_copy) };
        if chars.is_null() {
            unsafe { clear_exception(env) };
            return String::new();
        }
        let text = unsafe { std::ffi::CStr::from_ptr(chars) }
            .to_string_lossy()
            .into_owned();
        if let Some(release) = fns.ReleaseStringUTFChars {
            unsafe { release(env, value as sys::jstring, chars) };
        }
        text
    }

    unsafe fn read_int(env: *mut sys::JNIEnv, class: sys::jclass, name: &str) -> i32 {
        let fns = unsafe { table(env) };
        let (Some(field), Some(get_int)) = (fns.GetStaticFieldID, fns.GetStaticIntField) else {
            return 0;
        };
        let (Ok(c_name), Ok(c_sig)) = (CString::new(name), CString::new("I")) else {
            return 0;
        };
        let id = unsafe { field(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
        if id.is_null() {
            unsafe { clear_exception(env) };
            return 0;
        }
        unsafe { get_int(env, class, id) }
    }

    unsafe fn read_bool(env: *mut sys::JNIEnv, class: sys::jclass, name: &str) -> bool {
        let fns = unsafe { table(env) };
        let (Some(field), Some(get_bool)) = (fns.GetStaticFieldID, fns.GetStaticBooleanField) else {
            return false;
        };
        let (Ok(c_name), Ok(c_sig)) = (CString::new(name), CString::new("Z")) else {
            return false;
        };
        let id = unsafe { field(env, class, c_name.as_ptr(), c_sig.as_ptr()) };
        if id.is_null() {
            unsafe { clear_exception(env) };
            return false;
        }
        let value = unsafe { get_bool(env, class, id) };
        value != 0
    }

    /// 当前这一轮请求的序号；Java 侧靠它判断「这是新的请求」。
    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn channel_directory() -> Option<std::path::PathBuf> {
        crate::platform::config_directory().ok()
    }

    fn request_file() -> Option<std::path::PathBuf> {
        channel_directory().map(|dir| dir.join("ime_request.txt"))
    }

    fn result_file() -> Option<std::path::PathBuf> {
        channel_directory().map(|dir| dir.join("ime_result.txt"))
    }

    /// 序号要跨进程递增：Java 侧靠「比上次大」判断新请求，重启后从 1 开始会被忽略。
    fn next_seq(dir: &std::path::Path) -> u32 {
        let path = dir.join("ime_seq.txt");
        let previous = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let next = previous.saturating_add(1);
        let _ = std::fs::write(&path, next.to_string());
        next
    }

    /// 启动时清掉上一次留下的请求/结果，避免一开软件就弹一次歌词输入框。
    pub fn clear_pending() {
        if let Some(dir) = channel_directory() {
            let _ = std::fs::remove_file(dir.join("ime_request.txt"));
            let _ = std::fs::remove_file(dir.join("ime_result.txt"));
            let _ = std::fs::remove_file(dir.join("ime_request.tmp"));
            let _ = std::fs::remove_file(dir.join("ime_result.tmp"));
        }
    }

    /// 请求系统键盘：先把请求写进文件（Java 侧看门线程会读），再顺手 JNI 叫一声。
    ///
    /// 两条路随便哪条通都能弹出来，所以这里总是返回 Ok，具体走通与否看日志。
    pub fn start(initial: &str) -> Result<(), String> {
        SEEN.store(false, Ordering::Relaxed);
        let Some(path) = request_file() else {
            return Err("拿不到配置目录".into());
        };
        let seq = match path.parent() {
            Some(dir) => next_seq(dir),
            None => SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        };
        SEQ.store(seq, Ordering::Relaxed);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let staging = path.with_extension("tmp");
        if let Err(error) = std::fs::write(&staging, format!("{seq}\n{initial}")) {
            crate::android_entry::log(format!("系统键盘桥：写请求文件失败：{error}"));
        } else if let Err(error) = std::fs::rename(&staging, &path) {
            crate::android_entry::log(format!("系统键盘桥：替换请求文件失败：{error}"));
        }
        let direct = unsafe {
            with_env(|env, activity| {
                let Some(class) = (activity_class(env, activity)) else {
                    return Err("取不到 Activity 类".into());
                };
                unsafe { call_with_string(env, class, "startTextInput", initial) }
            })
            .unwrap_or_else(|| Err("拿不到 Android 上下文".into()))
        };
        match &direct {
            Ok(()) => crate::android_entry::log(format!(
                "系统键盘桥：请求 {seq} 已写入并调用 Java"
            )),
            Err(error) => crate::android_entry::log(format!(
                "系统键盘桥：请求 {seq} 已写文件，JNI 直调失败（{error}），交给看门线程"
            )),
        }
        Ok(())
    }

    pub fn set(text: &str) {
        unsafe {
            let _ = with_env(|env, activity| {
                let Some(class) = (unsafe { activity_class(env, activity) }) else {
                    return;
                };
                let _ = unsafe { call_with_string(env, class, "setTextInput", text) };
            });
        }
    }

    pub fn stop() {
        SEEN.store(true, Ordering::Relaxed);
        unsafe {
            let _ = with_env(|env, activity| {
                let Some(class) = (unsafe { activity_class(env, activity) }) else {
                    return;
                };
                let _ = unsafe { call_void(env, class, "stopTextInput") };
            });
        }
    }

    /// 轮询一次：用户点了「确定 / 取消」才返回；`commit` 为 true 表示确定。
    ///
    /// 结果走文件：`ime_result.txt` 第一行是 `序号\t是否确定`，从第二行起是文字。
    pub fn poll() -> Option<Event> {
        if SEEN.load(Ordering::Relaxed) {
            return None;
        }
        let seq = SEQ.load(Ordering::Relaxed);
        if seq == 0 {
            return None;
        }
        let path = result_file()?;
        let body = std::fs::read_to_string(path).ok()?;
        let (head, text) = body.split_once('\n')?;
        let (seq_text, commit_text) = head.split_once('\t')?;
        if seq_text.trim().parse::<u32>().ok()? != seq {
            return None;
        }
        SEEN.store(true, Ordering::Relaxed);
        if let Some(path) = result_file() {
            let _ = std::fs::remove_file(path);
        }
        Some(Event {
            text: text.trim_end_matches(['\n', '\r']).to_string(),
            commit: commit_text.trim() == "1",
        })
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use super::Event;

    pub fn start(_initial: &str) -> Result<(), String> {
        Err("只有 Android 需要系统键盘桥".into())
    }

    pub fn set(_text: &str) {}

    pub fn stop() {}

    pub fn poll() -> Option<Event> {
        None
    }

    pub fn clear_pending() {}
}

/// 一次输入结束的结果。
pub struct Event {
    pub text: String,
    /// true = 用户点了「确定」，false = 取消。
    pub commit: bool,
}

pub use imp::{clear_pending, poll, set, start, stop};