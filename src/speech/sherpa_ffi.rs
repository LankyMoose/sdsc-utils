//! Minimal dynamic FFI for the sherpa-onnx C API (online transducer path).
//!
//! We load `sherpa-onnx-c-api.dll` at runtime from a resolved DLC runtime
//! directory, preloading `onnxruntime.dll` +
//! `onnxruntime_providers_shared.dll` by full path first (same trick as
//! `vosk_ffi.rs`, independent of CEF's `SetDllDirectoryW` state). No
//! build-time link dependency. Covers only the streaming surface the speech
//! service uses (verified against v2.0.3 export table + `c-api.h`).

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_float, c_int};
use std::path::Path;
use std::sync::Arc;

#[repr(C)]
#[derive(Debug)]
pub struct SherpaOnnxOnlineRecognizer {
    _opaque: [u8; 0],
}
#[repr(C)]
#[derive(Debug)]
pub struct SherpaOnnxOnlineStream {
    _opaque: [u8; 0],
}

/// Incremental streaming result. All pointers are owned by the result object
/// and become invalid after `SherpaOnnxDestroyOnlineRecognizerResult`.
#[repr(C)]
#[derive(Debug)]
pub struct SherpaOnnxOnlineRecognizerResult {
    pub text: *const c_char,
    pub tokens: *const c_char,
    pub tokens_arr: *const *const c_char,
    pub timestamps: *const c_float,
    pub count: c_int,
    pub json: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineTransducerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub joiner: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineParaformerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineZipformer2CtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineNemoCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineToneCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineCtcFstDecoderConfig {
    pub graph: *const c_char,
    pub max_active: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxHomophoneReplacerConfig {
    pub dict_dir: *const c_char,
    pub lexicon: *const c_char,
    pub rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxFeatureConfig {
    pub sample_rate: c_int,
    pub feature_dim: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineModelConfig {
    pub transducer: SherpaOnnxOnlineTransducerModelConfig,
    pub paraformer: SherpaOnnxOnlineParaformerModelConfig,
    pub zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig,
    pub tokens: *const c_char,
    pub num_threads: c_int,
    pub provider: *const c_char,
    pub debug: c_int,
    pub model_type: *const c_char,
    pub modeling_unit: *const c_char,
    pub bpe_vocab: *const c_char,
    pub tokens_buf: *const c_char,
    pub tokens_buf_size: c_int,
    pub nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig,
    pub t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineRecognizerConfig {
    pub feat_config: SherpaOnnxFeatureConfig,
    pub model_config: SherpaOnnxOnlineModelConfig,
    pub decoding_method: *const c_char,
    pub max_active_paths: c_int,
    pub enable_endpoint: c_int,
    pub rule1_min_trailing_silence: c_float,
    pub rule2_min_trailing_silence: c_float,
    pub rule3_min_utterance_length: c_float,
    pub hotwords_file: *const c_char,
    pub hotwords_score: c_float,
    pub ctc_fst_decoder_config: SherpaOnnxOnlineCtcFstDecoderConfig,
    pub rule_fsts: *const c_char,
    pub rule_fars: *const c_char,
    pub blank_penalty: c_float,
    pub hotwords_buf: *const c_char,
    pub hotwords_buf_size: c_int,
    pub hr: SherpaOnnxHomophoneReplacerConfig,
}

pub type SherpaRecognizerCreate = unsafe extern "C" fn(
    config: *const SherpaOnnxOnlineRecognizerConfig,
) -> *const SherpaOnnxOnlineRecognizer;
pub type SherpaRecognizerDestroy =
    unsafe extern "C" fn(recognizer: *const SherpaOnnxOnlineRecognizer);
pub type SherpaStreamCreate = unsafe extern "C" fn(
    recognizer: *const SherpaOnnxOnlineRecognizer,
) -> *const SherpaOnnxOnlineStream;
pub type SherpaStreamDestroy = unsafe extern "C" fn(stream: *const SherpaOnnxOnlineStream);
pub type SherpaStreamAcceptWaveform = unsafe extern "C" fn(
    stream: *const SherpaOnnxOnlineStream,
    sample_rate: c_int,
    samples: *const c_float,
    n: c_int,
);
pub type SherpaStreamIsReady = unsafe extern "C" fn(
    recognizer: *const SherpaOnnxOnlineRecognizer,
    stream: *const SherpaOnnxOnlineStream,
) -> c_int;
pub type SherpaStreamDecode = unsafe extern "C" fn(
    recognizer: *const SherpaOnnxOnlineRecognizer,
    stream: *const SherpaOnnxOnlineStream,
);
pub type SherpaStreamGetResult = unsafe extern "C" fn(
    recognizer: *const SherpaOnnxOnlineRecognizer,
    stream: *const SherpaOnnxOnlineStream,
) -> *const SherpaOnnxOnlineRecognizerResult;
pub type SherpaResultDestroy =
    unsafe extern "C" fn(result: *const SherpaOnnxOnlineRecognizerResult);
pub type SherpaStreamIsEndpoint = unsafe extern "C" fn(
    recognizer: *const SherpaOnnxOnlineRecognizer,
    stream: *const SherpaOnnxOnlineStream,
) -> c_int;
pub type SherpaStreamReset = unsafe extern "C" fn(
    recognizer: *const SherpaOnnxOnlineRecognizer,
    stream: *const SherpaOnnxOnlineStream,
);
pub type SherpaStreamInputFinished = unsafe extern "C" fn(stream: *const SherpaOnnxOnlineStream);
pub type SherpaGetVersionStr = unsafe extern "C" fn() -> *const c_char;

#[derive(Clone)]
pub struct SherpaApi {
    inner: Arc<SherpaApiInner>,
}

struct SherpaApiInner {
    pub recognizer_create: SherpaRecognizerCreate,
    pub recognizer_destroy: SherpaRecognizerDestroy,
    pub stream_create: SherpaStreamCreate,
    pub stream_destroy: SherpaStreamDestroy,
    pub stream_accept_waveform: SherpaStreamAcceptWaveform,
    pub stream_is_ready: SherpaStreamIsReady,
    pub stream_decode: SherpaStreamDecode,
    pub stream_get_result: SherpaStreamGetResult,
    pub result_destroy: SherpaResultDestroy,
    pub stream_is_endpoint: SherpaStreamIsEndpoint,
    pub stream_reset: SherpaStreamReset,
    pub stream_input_finished: SherpaStreamInputFinished,
    pub version_str: SherpaGetVersionStr,
    // Keep library handles alive for process lifetime of this API.
    #[cfg(windows)]
    _libs: Vec<windows::Win32::Foundation::HMODULE>,
    #[cfg(not(windows))]
    _libs: Vec<()>,
}

// The raw function pointers are plain C fn pointers; library handles are kept
// alive in _libs. Sending across threads is safe as long as sherpa itself is
// used according to its API (we confine recognizer+stream to one worker
// thread).
unsafe impl Send for SherpaApiInner {}
unsafe impl Sync for SherpaApiInner {}

impl SherpaApi {
    pub fn load(runtime_dir: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        {
            load_windows(runtime_dir)
        }
        #[cfg(not(windows))]
        {
            let _ = runtime_dir;
            Err("Sherpa dynamic loading is not implemented on this platform".to_string())
        }
    }

    pub unsafe fn recognizer_create(
        &self,
        config: *const SherpaOnnxOnlineRecognizerConfig,
    ) -> *const SherpaOnnxOnlineRecognizer {
        unsafe { (self.inner.recognizer_create)(config) }
    }
    pub unsafe fn recognizer_destroy(&self, recognizer: *const SherpaOnnxOnlineRecognizer) {
        unsafe { (self.inner.recognizer_destroy)(recognizer) }
    }
    pub unsafe fn stream_create(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
    ) -> *const SherpaOnnxOnlineStream {
        unsafe { (self.inner.stream_create)(recognizer) }
    }
    pub unsafe fn stream_destroy(&self, stream: *const SherpaOnnxOnlineStream) {
        unsafe { (self.inner.stream_destroy)(stream) }
    }
    pub unsafe fn stream_accept_waveform(
        &self,
        stream: *const SherpaOnnxOnlineStream,
        sample_rate: c_int,
        samples: *const c_float,
        n: c_int,
    ) {
        unsafe { (self.inner.stream_accept_waveform)(stream, sample_rate, samples, n) }
    }
    pub unsafe fn stream_is_ready(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) -> c_int {
        unsafe { (self.inner.stream_is_ready)(recognizer, stream) }
    }
    pub unsafe fn stream_decode(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) {
        unsafe { (self.inner.stream_decode)(recognizer, stream) }
    }
    pub unsafe fn stream_get_result(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) -> *const SherpaOnnxOnlineRecognizerResult {
        unsafe { (self.inner.stream_get_result)(recognizer, stream) }
    }
    pub unsafe fn result_destroy(&self, result: *const SherpaOnnxOnlineRecognizerResult) {
        unsafe { (self.inner.result_destroy)(result) }
    }
    pub unsafe fn stream_is_endpoint(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) -> c_int {
        unsafe { (self.inner.stream_is_endpoint)(recognizer, stream) }
    }
    pub unsafe fn stream_reset(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) {
        unsafe { (self.inner.stream_reset)(recognizer, stream) }
    }
    pub unsafe fn stream_input_finished(&self, stream: *const SherpaOnnxOnlineStream) {
        unsafe { (self.inner.stream_input_finished)(stream) }
    }
    pub fn version_str(&self) -> String {
        unsafe {
            let p = (self.inner.version_str)();
            if p.is_null() {
                return String::new();
            }
            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

#[cfg(windows)]
fn load_windows(runtime_dir: &Path) -> Result<SherpaApi, String> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::core::{HSTRING, PCSTR};

    if !runtime_dir.is_dir() {
        return Err(format!(
            "Sherpa runtime directory not found: {}",
            runtime_dir.display()
        ));
    }

    // Preload ONNX Runtime deps by full path before the C-API DLL, same trick
    // as `vosk_ffi.rs`: makes resolution independent of process-global DLL
    // search state (CEF uses SetDllDirectoryW). Missing files are not fatal
    // here; the C-API load reports a clearer error.
    let deps = ["onnxruntime.dll", "onnxruntime_providers_shared.dll"];
    let mut libs: Vec<HMODULE> = Vec::new();
    for dep in deps {
        let path = runtime_dir.join(dep);
        if !path.is_file() {
            continue;
        }
        let wide = HSTRING::from(path.as_os_str());
        let h = unsafe { LoadLibraryW(&wide) }
            .map_err(|e| format!("failed to load {dep} from {}: {e}", runtime_dir.display()))?;
        libs.push(h);
    }

    let capi = runtime_dir.join("sherpa-onnx-c-api.dll");
    if !capi.is_file() {
        return Err(format!(
            "sherpa-onnx-c-api.dll not found in {}",
            runtime_dir.display()
        ));
    }
    let wide = HSTRING::from(capi.as_os_str());
    let h = unsafe { LoadLibraryW(&wide) }.map_err(|e| {
        format!(
            "failed to load sherpa-onnx-c-api.dll from {}: {e}",
            runtime_dir.display()
        )
    })?;
    libs.push(h);

    unsafe fn sym<T: Copy>(
        lib: windows::Win32::Foundation::HMODULE,
        name: &str,
    ) -> Result<T, String> {
        let cname = std::ffi::CString::new(name).map_err(|_| format!("bad symbol name {name}"))?;
        let p = unsafe { GetProcAddress(lib, PCSTR(cname.as_ptr() as *const u8)) }
            .ok_or_else(|| format!("missing Sherpa symbol: {name}"))?;
        Ok(unsafe { std::mem::transmute_copy::<unsafe extern "system" fn() -> isize, T>(&p) })
    }

    let api = unsafe {
        SherpaApiInner {
            recognizer_create: sym(h, "SherpaOnnxCreateOnlineRecognizer")?,
            recognizer_destroy: sym(h, "SherpaOnnxDestroyOnlineRecognizer")?,
            stream_create: sym(h, "SherpaOnnxCreateOnlineStream")?,
            stream_destroy: sym(h, "SherpaOnnxDestroyOnlineStream")?,
            stream_accept_waveform: sym(h, "SherpaOnnxOnlineStreamAcceptWaveform")?,
            stream_is_ready: sym(h, "SherpaOnnxIsOnlineStreamReady")?,
            stream_decode: sym(h, "SherpaOnnxDecodeOnlineStream")?,
            stream_get_result: sym(h, "SherpaOnnxGetOnlineStreamResult")?,
            result_destroy: sym(h, "SherpaOnnxDestroyOnlineRecognizerResult")?,
            stream_is_endpoint: sym(h, "SherpaOnnxOnlineStreamIsEndpoint")?,
            stream_reset: sym(h, "SherpaOnnxOnlineStreamReset")?,
            stream_input_finished: sym(h, "SherpaOnnxOnlineStreamInputFinished")?,
            version_str: sym(h, "SherpaOnnxGetVersionStr")?,
            _libs: libs,
        }
    };

    Ok(SherpaApi {
        inner: Arc::new(api),
    })
}
