//! 精简的 ONNX Runtime C API 动态绑定。
//!
//! 安卓端的 `libonnxruntime.so`（取自 `com.microsoft.onnxruntime:onnxruntime-android`）
//! 随 APK 一起安装，本模块用 `dlopen` / `dlsym` 在运行时取到 `OrtGetApiBase`，
//! 不参与链接期依赖；桌面端调试时可用环境变量 `RYNTHV_ORT_LIB` 指定一份宿主库。
//!
//! `OrtApi` 是一张只增不改的函数指针表（新版本只在末尾追加字段），所以这里只按
//! 下标读取需要的槽位，不必把整张表翻译成 Rust 结构体。下标的来源是
//! onnxruntime `include/onnxruntime/core/session/onnxruntime_c_api.h`（v1.18 与
//! v1.31 的前 110 个槽位逐一核对过一致）。

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

/// `OrtStatus*`（不透明，空指针表示成功）。
type Status = *mut c_void;

/// 请求的 C API 版本：v1.18 的 `ORT_API_VERSION`，1.18 及之后的运行时都支持。
const ORT_API_VERSION: u32 = 18;
const LOGGING_LEVEL_ERROR: i32 = 3;
const GRAPH_OPT_ENABLE_ALL: i32 = 99;
const ALLOCATOR_DEVICE: i32 = 0;
const MEM_TYPE_DEFAULT: i32 = 0;

pub const TYPE_FLOAT: i32 = 1;
pub const TYPE_INT64: i32 = 7;
pub const TYPE_BOOL: i32 = 9;

// ---- OrtApi 槽位下标（append-only，跨版本稳定） --------------------------
const IDX_GET_ERROR_MESSAGE: usize = 2;
const IDX_CREATE_ENV: usize = 3;
const IDX_DISABLE_TELEMETRY_EVENTS: usize = 6;
const IDX_CREATE_SESSION: usize = 7;
const IDX_RUN: usize = 9;
const IDX_CREATE_SESSION_OPTIONS: usize = 10;
const IDX_SET_SESSION_GRAPH_OPTIMIZATION_LEVEL: usize = 23;
const IDX_SET_INTRA_OP_NUM_THREADS: usize = 24;
const IDX_SET_INTER_OP_NUM_THREADS: usize = 25;
const IDX_SESSION_GET_INPUT_COUNT: usize = 30;
const IDX_SESSION_GET_OUTPUT_COUNT: usize = 31;
const IDX_SESSION_GET_INPUT_NAME: usize = 36;
const IDX_SESSION_GET_OUTPUT_NAME: usize = 37;
const IDX_CREATE_TENSOR_WITH_DATA_AS_ORT_VALUE: usize = 49;
const IDX_GET_TENSOR_MUTABLE_DATA: usize = 51;
const IDX_GET_TENSOR_ELEMENT_TYPE: usize = 60;
const IDX_GET_DIMENSIONS_COUNT: usize = 61;
const IDX_GET_DIMENSIONS: usize = 62;
const IDX_GET_TENSOR_SHAPE_ELEMENT_COUNT: usize = 64;
const IDX_GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
const IDX_CREATE_CPU_MEMORY_INFO: usize = 69;
const IDX_ALLOCATOR_FREE: usize = 76;
const IDX_GET_ALLOCATOR_WITH_DEFAULT_OPTIONS: usize = 78;
const IDX_RELEASE_ENV: usize = 92;
const IDX_RELEASE_STATUS: usize = 93;
const IDX_RELEASE_MEMORY_INFO: usize = 94;
const IDX_RELEASE_SESSION: usize = 95;
const IDX_RELEASE_VALUE: usize = 96;
const IDX_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO: usize = 99;
const IDX_RELEASE_SESSION_OPTIONS: usize = 100;

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}
const RTLD_NOW: c_int = 2;

#[repr(C)]
struct OrtApiTable {
    _opaque: [u8; 0],
}

#[repr(C)]
struct OrtApiBase {
    get_api: Option<unsafe extern "C" fn(u32) -> *const OrtApiTable>,
    get_version_string: Option<unsafe extern "C" fn() -> *const c_char>,
}

struct Inner {
    api: *const OrtApiTable,
    env: *mut c_void,
    version: String,
}
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

impl Inner {
    /// 从 `OrtApi` 表里按下标取一个函数指针。
    unsafe fn slot<T: Copy>(&self, index: usize) -> T {
        unsafe { ptr::read((self.api as *const *const c_void).add(index) as *const T) }
    }

    /// 把非空 `OrtStatus*` 转成错误文本并释放它。
    fn take_error(&self, status: Status) -> String {
        unsafe {
            let get_message: unsafe extern "C" fn(Status) -> *const c_char =
                self.slot(IDX_GET_ERROR_MESSAGE);
            let release: unsafe extern "C" fn(Status) = self.slot(IDX_RELEASE_STATUS);
            let message = get_message(status);
            let text = if message.is_null() {
                "未知错误".to_owned()
            } else {
                CStr::from_ptr(message).to_string_lossy().into_owned()
            };
            release(status);
            text
        }
    }

    fn check(&self, status: Status) -> Result<(), String> {
        if status.is_null() {
            Ok(())
        } else {
            Err(self.take_error(status))
        }
    }

    unsafe fn release(&self, index: usize, handle: *mut c_void) {
        if handle.is_null() {
            return;
        }
        unsafe {
            let release: unsafe extern "C" fn(*mut c_void) = self.slot(index);
            release(handle);
        }
    }
}

/// 已加载的 ONNX Runtime 库与全局环境。克隆代价很小（内部是 `Arc`）。
#[derive(Clone)]
pub struct Ort {
    inner: Arc<Inner>,
}

impl Ort {
    /// 加载内置/系统路径中的 `libonnxruntime.so`（可用 `RYNTHV_ORT_LIB` 覆盖）。
    pub fn load() -> Result<Self, String> {
        Self::load_from(std::env::var_os("RYNTHV_ORT_LIB").map(std::path::PathBuf::from))
    }

    pub fn load_from(path: Option<std::path::PathBuf>) -> Result<Self, String> {
        let (name, shown) = match path {
            Some(path) => (
                CString::new(path.to_string_lossy().into_owned())
                    .map_err(|_| "ONNX Runtime 路径包含非法字符".to_owned())?,
                path.display().to_string(),
            ),
            None => (c"libonnxruntime.so".to_owned(), "libonnxruntime.so".to_owned()),
        };
        unsafe {
            let handle = dlopen(name.as_ptr(), RTLD_NOW);
            if handle.is_null() {
                let detail = dlerror();
                let detail = if detail.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(detail).to_string_lossy().into_owned()
                };
                return Err(format!("无法加载 ONNX Runtime（{shown}）：{detail}"));
            }
            let symbol = dlsym(handle, c"OrtGetApiBase".as_ptr());
            if symbol.is_null() {
                return Err(format!("{shown} 里找不到 OrtGetApiBase"));
            }
            let get_base: unsafe extern "C" fn() -> *const OrtApiBase = std::mem::transmute(symbol);
            let base = get_base();
            if base.is_null() {
                return Err(format!("{shown} 的 OrtGetApiBase 返回空指针"));
            }
            let get_version = (*base).get_version_string;
            let version = get_version
                .map(|f| CStr::from_ptr(f()).to_string_lossy().into_owned())
                .unwrap_or_else(|| "未知版本".into());
            let get_api = (*base)
                .get_api
                .ok_or_else(|| format!("{shown} 未提供 GetApi"))?;
            let api = get_api(ORT_API_VERSION);
            if api.is_null() {
                return Err(format!(
                    "ONNX Runtime {version} 不支持 C API v{ORT_API_VERSION}"
                ));
            }
            let mut inner = Inner {
                api,
                env: ptr::null_mut(),
                version,
            };
            let create_env: unsafe extern "C" fn(i32, *const c_char, *mut *mut c_void) -> Status =
                inner.slot(IDX_CREATE_ENV);
            let mut env = ptr::null_mut();
            inner.check(create_env(LOGGING_LEVEL_ERROR, c"rynthv".as_ptr(), &mut env))?;
            let disable_telemetry: unsafe extern "C" fn(*const c_void) -> Status =
                inner.slot(IDX_DISABLE_TELEMETRY_EVENTS);
            let status = disable_telemetry(env);
            if !status.is_null() {
                // 遥测关闭失败不影响推理，吞掉错误但释放状态对象。
                let _ = inner.take_error(status);
            }
            inner.env = env;
            Ok(Self {
                inner: Arc::new(inner),
            })
        }
    }

    pub fn version(&self) -> &str {
        &self.inner.version
    }

    /// 创建一个 CPU 推理会话（线程数由 `threads` 指定，至少 1）。
    pub fn create_session(&self, model: &Path, threads: i32) -> Result<Session, String> {
        let path = CString::new(model.to_string_lossy().into_owned())
            .map_err(|_| "模型路径包含非法字符".to_owned())?;
        let inner = &self.inner;
        unsafe {
            let create_options: unsafe extern "C" fn(*mut *mut c_void) -> Status =
                inner.slot(IDX_CREATE_SESSION_OPTIONS);
            let mut options = ptr::null_mut();
            inner.check(create_options(&mut options))?;
            // 从这里起任何失败都要释放 options。
            let result = (|| -> Result<*mut c_void, String> {
                let set_level: unsafe extern "C" fn(*mut c_void, i32) -> Status =
                    inner.slot(IDX_SET_SESSION_GRAPH_OPTIMIZATION_LEVEL);
                inner.check(set_level(options, GRAPH_OPT_ENABLE_ALL))?;
                let set_intra: unsafe extern "C" fn(*mut c_void, i32) -> Status =
                    inner.slot(IDX_SET_INTRA_OP_NUM_THREADS);
                inner.check(set_intra(options, threads.max(1)))?;
                let set_inter: unsafe extern "C" fn(*mut c_void, i32) -> Status =
                    inner.slot(IDX_SET_INTER_OP_NUM_THREADS);
                inner.check(set_inter(options, 1))?;
                let create: unsafe extern "C" fn(
                    *const c_void,
                    *const c_char,
                    *const c_void,
                    *mut *mut c_void,
                ) -> Status = inner.slot(IDX_CREATE_SESSION);
                let mut session = ptr::null_mut();
                inner.check(create(inner.env, path.as_ptr(), options, &mut session))?;
                Ok(session)
            })();
            inner.release(IDX_RELEASE_SESSION_OPTIONS, options);
            let session = result?;
            // 从这里起失败要释放 session。
            let built = (|| -> Result<Session, String> {
                let mut memory_info = ptr::null_mut();
                let create_mem: unsafe extern "C" fn(i32, i32, *mut *mut c_void) -> Status =
                    inner.slot(IDX_CREATE_CPU_MEMORY_INFO);
                inner.check(create_mem(ALLOCATOR_DEVICE, MEM_TYPE_DEFAULT, &mut memory_info))?;
                let names = (|| -> Result<(Vec<String>, Vec<String>), String> {
                    let inputs = session_names(inner, session, true)?;
                    let outputs = session_names(inner, session, false)?;
                    Ok((inputs, outputs))
                })();
                let (inputs, outputs) = match names {
                    Ok(names) => names,
                    Err(error) => {
                        inner.release(IDX_RELEASE_MEMORY_INFO, memory_info);
                        return Err(error);
                    }
                };
                Ok(Session {
                    ort: self.clone(),
                    handle: session,
                    memory_info,
                    inputs,
                    outputs,
                })
            })();
            if built.is_err() {
                inner.release(IDX_RELEASE_SESSION, session);
            }
            built
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        unsafe {
            self.release(IDX_RELEASE_ENV, self.env);
        }
    }
}

/// 读取会话的输入（`inputs = true`）或输出名字列表。
unsafe fn session_names(
    inner: &Inner,
    session: *mut c_void,
    inputs: bool,
) -> Result<Vec<String>, String> {
    unsafe {
        let get_count: unsafe extern "C" fn(*const c_void, *mut usize) -> Status =
            inner.slot(if inputs {
                IDX_SESSION_GET_INPUT_COUNT
            } else {
                IDX_SESSION_GET_OUTPUT_COUNT
            });
        let get_name: unsafe extern "C" fn(
            *const c_void,
            usize,
            *mut c_void,
            *mut *mut c_char,
        ) -> Status = inner.slot(if inputs {
            IDX_SESSION_GET_INPUT_NAME
        } else {
            IDX_SESSION_GET_OUTPUT_NAME
        });
        let mut count = 0usize;
        inner.check(get_count(session, &mut count))?;
        let get_allocator: unsafe extern "C" fn(*mut *mut c_void) -> Status =
            inner.slot(IDX_GET_ALLOCATOR_WITH_DEFAULT_OPTIONS);
        let mut allocator = ptr::null_mut();
        inner.check(get_allocator(&mut allocator))?;
        let allocator_free: unsafe extern "C" fn(*mut c_void, *mut c_void) =
            inner.slot(IDX_ALLOCATOR_FREE);
        let mut names = Vec::with_capacity(count);
        for index in 0..count {
            let mut raw: *mut c_char = ptr::null_mut();
            let status = get_name(session, index, allocator, &mut raw);
            if let Err(error) = inner.check(status) {
                return Err(format!("读取模型输入输出名失败：{error}"));
            }
            if !raw.is_null() {
                names.push(CStr::from_ptr(raw).to_string_lossy().into_owned());
                allocator_free(allocator, raw as *mut c_void);
            }
        }
        Ok(names)
    }
}

/// 一块张量数据（生命周期借用自调用方）。
pub enum TensorData<'a> {
    F32(&'a [f32]),
    I64(&'a [i64]),
    Bool(&'a [u8]),
}

pub struct InputTensor<'a> {
    pub name: &'a str,
    pub dims: &'a [i64],
    pub data: TensorData<'a>,
}

/// 推理输出：维度与拷贝出来的数据。
pub enum OutputData {
    F32(Vec<f32>),
    I64(Vec<i64>),
    Bool(Vec<u8>),
    Other(i32, usize),
}

pub struct OutputTensor {
    pub dims: Vec<i64>,
    pub data: OutputData,
}

impl OutputTensor {
    pub fn as_f32(&self) -> Result<&[f32], String> {
        match &self.data {
            OutputData::F32(values) => Ok(values),
            _ => Err("输出张量不是 float32".into()),
        }
    }

    /// 布尔张量（ONNX BOOL 每元素 1 字节，0/1）。
    pub fn as_bool(&self) -> Result<&[u8], String> {
        match &self.data {
            OutputData::Bool(values) => Ok(values),
            _ => Err("输出张量不是 bool".into()),
        }
    }

    pub fn as_i64(&self) -> Result<&[i64], String> {
        match &self.data {
            OutputData::I64(values) => Ok(values),
            _ => Err("输出张量不是 int64".into()),
        }
    }
}

/// 一个已加载的 ONNX 模型会话。`Send`，可在后台线程里独占使用。
pub struct Session {
    ort: Ort,
    handle: *mut c_void,
    memory_info: *mut c_void,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            self.ort.inner.release(IDX_RELEASE_SESSION, self.handle);
            self.ort
                .inner
                .release(IDX_RELEASE_MEMORY_INFO, self.memory_info);
        }
    }
}

impl Session {
    /// 按输入名/输出名执行一次推理。`inputs` 的名字必须都在 `self.inputs` 里。
    pub fn run(
        &self,
        inputs: &[InputTensor],
        output_names: &[&str],
    ) -> Result<Vec<OutputTensor>, String> {
        let inner = &self.ort.inner;
        unsafe {
            // 组装输入名与张量。所有 CString / 数据缓冲区都活到 Run 返回之后。
            let names: Vec<CString> = inputs
                .iter()
                .map(|input| CString::new(input.name).map_err(|_| "输入名非法".to_owned()))
                .collect::<Result<_, _>>()?;
            let out_names: Vec<CString> = output_names
                .iter()
                .map(|name| CString::new(*name).map_err(|_| "输出名非法".to_owned()))
                .collect::<Result<_, _>>()?;
            let create_tensor: unsafe extern "C" fn(
                *const c_void,
                *mut c_void,
                usize,
                *const i64,
                usize,
                i32,
                *mut *mut c_void,
            ) -> Status = inner.slot(IDX_CREATE_TENSOR_WITH_DATA_AS_ORT_VALUE);
            let mut values: Vec<*mut c_void> = Vec::with_capacity(inputs.len());
            let mut failure: Option<String> = None;
            for (input, _) in inputs.iter().zip(&names) {
                let (element_type, pointer, bytes) = match &input.data {
                    TensorData::F32(data) => {
                        (TYPE_FLOAT, data.as_ptr() as *mut c_void, data.len() * 4)
                    }
                    TensorData::I64(data) => {
                        (TYPE_INT64, data.as_ptr() as *mut c_void, data.len() * 8)
                    }
                    TensorData::Bool(data) => (TYPE_BOOL, data.as_ptr() as *mut c_void, data.len()),
                };
                let mut value = ptr::null_mut();
                let status = create_tensor(
                    self.memory_info,
                    pointer,
                    bytes,
                    input.dims.as_ptr(),
                    input.dims.len(),
                    element_type,
                    &mut value,
                );
                if let Err(error) = inner.check(status) {
                    failure = Some(format!("构造张量 {} 失败：{error}", input.name));
                    break;
                }
                values.push(value);
            }
            if failure.is_none() {
                let input_name_ptrs: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
                let out_name_ptrs: Vec<*const c_char> =
                    out_names.iter().map(|n| n.as_ptr()).collect();
                let mut outputs: Vec<*mut c_void> = vec![ptr::null_mut(); out_names.len()];
                let run: unsafe extern "C" fn(
                    *mut c_void,
                    *const c_void,
                    *const *const c_char,
                    *const *const c_void,
                    usize,
                    *const *const c_char,
                    usize,
                    *mut *mut c_void,
                ) -> Status = inner.slot(IDX_RUN);
                let status = run(
                    self.handle,
                    ptr::null(),
                    input_name_ptrs.as_ptr(),
                    values.as_ptr() as *const *const c_void,
                    values.len(),
                    out_name_ptrs.as_ptr(),
                    out_name_ptrs.len(),
                    outputs.as_mut_ptr(),
                );
                let run_result = inner.check(status);
                let result = match run_result {
                    Ok(()) => read_outputs(inner, &outputs),
                    Err(error) => Err(format!("推理失败：{error}")),
                };
                for value in outputs {
                    inner.release(IDX_RELEASE_VALUE, value);
                }
                for value in &values {
                    inner.release(IDX_RELEASE_VALUE, *value);
                }
                return result;
            }
            for value in &values {
                inner.release(IDX_RELEASE_VALUE, *value);
            }
            Err(failure.unwrap_or_else(|| "推理失败".into()))
        }
    }
}

unsafe fn read_outputs(inner: &Inner, outputs: &[*mut c_void]) -> Result<Vec<OutputTensor>, String> {
    unsafe {
        let get_shape: unsafe extern "C" fn(*const c_void, *mut *mut c_void) -> Status =
            inner.slot(IDX_GET_TENSOR_TYPE_AND_SHAPE);
        let get_type: unsafe extern "C" fn(*const c_void, *mut i32) -> Status =
            inner.slot(IDX_GET_TENSOR_ELEMENT_TYPE);
        let get_rank: unsafe extern "C" fn(*const c_void, *mut usize) -> Status =
            inner.slot(IDX_GET_DIMENSIONS_COUNT);
        let get_dims: unsafe extern "C" fn(*const c_void, *mut i64, usize) -> Status =
            inner.slot(IDX_GET_DIMENSIONS);
        let get_count: unsafe extern "C" fn(*const c_void, *mut usize) -> Status =
            inner.slot(IDX_GET_TENSOR_SHAPE_ELEMENT_COUNT);
        let get_data: unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> Status =
            inner.slot(IDX_GET_TENSOR_MUTABLE_DATA);
        let mut result = Vec::with_capacity(outputs.len());
        for &value in outputs {
            if value.is_null() {
                return Err("推理没有返回输出张量".into());
            }
            let mut info = ptr::null_mut();
            inner.check(get_shape(value, &mut info))?;
            let parsed = (|| -> Result<OutputTensor, String> {
                let mut element_type = 0i32;
                inner.check(get_type(info, &mut element_type))?;
                let mut rank = 0usize;
                inner.check(get_rank(info, &mut rank))?;
                let mut dims = vec![0i64; rank];
                if rank > 0 {
                    inner.check(get_dims(info, dims.as_mut_ptr(), rank))?;
                }
                let mut count = 0usize;
                inner.check(get_count(info, &mut count))?;
                let mut data_ptr: *mut c_void = ptr::null_mut();
                inner.check(get_data(value, &mut data_ptr))?;
                let data = match element_type {
                    TYPE_FLOAT => OutputData::F32(
                        std::slice::from_raw_parts(data_ptr as *const f32, count).to_vec(),
                    ),
                    TYPE_BOOL => OutputData::Bool(
                        std::slice::from_raw_parts(data_ptr as *const u8, count).to_vec(),
                    ),
                    TYPE_INT64 => OutputData::I64(
                        std::slice::from_raw_parts(data_ptr as *const i64, count).to_vec(),
                    ),
                    other => OutputData::Other(other, count),
                };
                Ok(OutputTensor { dims, data })
            })();
            inner.release(IDX_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO, info);
            result.push(parsed?);
        }
        Ok(result)
    }
}