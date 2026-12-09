//! Minimal dynamic FFI for libvosk.
//!
//! We load libvosk at runtime from a resolved DLC/runtime directory. No
//! build-time import library, no vosk-sys link dependency. The function table
//! covers only the C API surface the speech service uses.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_float, c_int};
use std::path::Path;
use std::sync::Arc;

#[repr(C)]
#[derive(Debug)]
pub struct VoskModel {
    _opaque: [u8; 0],
}
#[repr(C)]
#[derive(Debug)]
pub struct VoskRecognizer {
    _opaque: [u8; 0],
}

pub type VoskModelNew = unsafe extern "C" fn(model_path: *const c_char) -> *mut VoskModel;
pub type VoskModelFree = unsafe extern "C" fn(model: *mut VoskModel);
pub type VoskRecognizerNew =
    unsafe extern "C" fn(model: *mut VoskModel, sample_rate: c_float) -> *mut VoskRecognizer;
pub type VoskRecognizerFree = unsafe extern "C" fn(recognizer: *mut VoskRecognizer);
pub type VoskRecognizerSetWords =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer, words: c_int);
pub type VoskRecognizerSetPartialWords =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer, partial_words: c_int);
pub type VoskRecognizerSetMaxAlternatives =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer, max_alternatives: c_int);
pub type VoskRecognizerAcceptWaveformS =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer, data: *const i16, length: c_int) -> c_int;
pub type VoskRecognizerPartialResult =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer) -> *const c_char;
pub type VoskRecognizerResult =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer) -> *const c_char;
pub type VoskRecognizerFinalResult =
    unsafe extern "C" fn(recognizer: *mut VoskRecognizer) -> *const c_char;
pub type VoskRecognizerReset = unsafe extern "C" fn(recognizer: *mut VoskRecognizer);
pub type VoskSetLogLevel = unsafe extern "C" fn(log_level: c_int);

#[derive(Clone)]
pub struct VoskApi {
    inner: Arc<VoskApiInner>,
}

struct VoskApiInner {
    pub model_new: VoskModelNew,
    pub model_free: VoskModelFree,
    pub recognizer_new: VoskRecognizerNew,
    pub recognizer_free: VoskRecognizerFree,
    pub recognizer_set_words: VoskRecognizerSetWords,
    pub recognizer_set_partial_words: VoskRecognizerSetPartialWords,
    pub recognizer_set_max_alternatives: VoskRecognizerSetMaxAlternatives,
    pub recognizer_accept_waveform_s: VoskRecognizerAcceptWaveformS,
    pub recognizer_partial_result: VoskRecognizerPartialResult,
    pub recognizer_result: VoskRecognizerResult,
    pub recognizer_final_result: VoskRecognizerFinalResult,
    pub recognizer_reset: VoskRecognizerReset,
    pub set_log_level: VoskSetLogLevel,
    // Keep library handles alive for process lifetime of this API.
    #[cfg(windows)]
    _libs: Vec<windows::Win32::Foundation::HMODULE>,
    #[cfg(not(windows))]
    _libs: Vec<()>,
}

// The raw function pointers are plain C fn pointers; library handles are kept
// alive in _libs. Sending across threads is safe as long as libvosk itself is
// used according to its API (we confine recognizer to one worker thread).
unsafe impl Send for VoskApiInner {}
unsafe impl Sync for VoskApiInner {}

impl VoskApi {
    pub fn load(runtime_dir: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        {
            load_windows(runtime_dir)
        }
        #[cfg(not(windows))]
        {
            let _ = runtime_dir;
            Err("Vosk dynamic loading is not implemented on this platform".to_string())
        }
    }

    pub unsafe fn model_new(&self, model_path: *const c_char) -> *mut VoskModel {
        unsafe { (self.inner.model_new)(model_path) }
    }
    pub unsafe fn model_free(&self, model: *mut VoskModel) {
        unsafe { (self.inner.model_free)(model) }
    }
    pub unsafe fn recognizer_new(
        &self,
        model: *mut VoskModel,
        sample_rate: c_float,
    ) -> *mut VoskRecognizer {
        unsafe { (self.inner.recognizer_new)(model, sample_rate) }
    }
    pub unsafe fn recognizer_free(&self, recognizer: *mut VoskRecognizer) {
        unsafe { (self.inner.recognizer_free)(recognizer) }
    }
    pub unsafe fn recognizer_set_words(&self, recognizer: *mut VoskRecognizer, words: c_int) {
        unsafe { (self.inner.recognizer_set_words)(recognizer, words) }
    }
    pub unsafe fn recognizer_set_partial_words(
        &self,
        recognizer: *mut VoskRecognizer,
        partial_words: c_int,
    ) {
        unsafe { (self.inner.recognizer_set_partial_words)(recognizer, partial_words) }
    }
    pub unsafe fn recognizer_set_max_alternatives(
        &self,
        recognizer: *mut VoskRecognizer,
        max_alternatives: c_int,
    ) {
        unsafe { (self.inner.recognizer_set_max_alternatives)(recognizer, max_alternatives) }
    }
    pub unsafe fn recognizer_accept_waveform_s(
        &self,
        recognizer: *mut VoskRecognizer,
        data: *const i16,
        length: c_int,
    ) -> c_int {
        unsafe { (self.inner.recognizer_accept_waveform_s)(recognizer, data, length) }
    }
    pub unsafe fn recognizer_partial_result(
        &self,
        recognizer: *mut VoskRecognizer,
    ) -> *const c_char {
        unsafe { (self.inner.recognizer_partial_result)(recognizer) }
    }
    pub unsafe fn recognizer_result(&self, recognizer: *mut VoskRecognizer) -> *const c_char {
        unsafe { (self.inner.recognizer_result)(recognizer) }
    }
    pub unsafe fn recognizer_final_result(&self, recognizer: *mut VoskRecognizer) -> *const c_char {
        unsafe { (self.inner.recognizer_final_result)(recognizer) }
    }
    pub unsafe fn recognizer_reset(&self, recognizer: *mut VoskRecognizer) {
        unsafe { (self.inner.recognizer_reset)(recognizer) }
    }
    pub fn set_log_level(&self, log_level: c_int) {
        unsafe { (self.inner.set_log_level)(log_level) }
    }
}

#[cfg(windows)]
fn load_windows(runtime_dir: &Path) -> Result<VoskApi, String> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::core::{HSTRING, PCSTR};

    if !runtime_dir.is_dir() {
        return Err(format!(
            "Vosk runtime directory not found: {}",
            runtime_dir.display()
        ));
    }

    // Preload MinGW deps by full path. They are usually already-loaded by
    // name resolution when libvosk is loaded from the same dir, but preloading
    // makes resolution independent of process-global DLL search state (CEF uses
    // SetDllDirectoryW). Windows resolves already-loaded module base names
    // first for dependency lookup.
    let deps = [
        "libwinpthread-1.dll",
        "libgcc_s_seh-1.dll",
        "libstdc++-6.dll",
    ];
    let mut libs: Vec<HMODULE> = Vec::new();
    for dep in deps {
        let path = runtime_dir.join(dep);
        if !path.is_file() {
            continue; // not fatal here; libvosk load will report a clearer error
        }
        let wide = HSTRING::from(path.as_os_str());
        let h = unsafe { LoadLibraryW(&wide) }
            .map_err(|e| format!("failed to load {dep} from {}: {e}", runtime_dir.display()))?;
        libs.push(h);
    }

    let libvosk = runtime_dir.join("libvosk.dll");
    if !libvosk.is_file() {
        return Err(format!(
            "libvosk.dll not found in {}",
            runtime_dir.display()
        ));
    }
    let wide = HSTRING::from(libvosk.as_os_str());
    let h = unsafe { LoadLibraryW(&wide) }.map_err(|e| {
        format!(
            "failed to load libvosk.dll from {}: {e}",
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
            .ok_or_else(|| format!("missing Vosk symbol: {name}"))?;
        Ok(unsafe { std::mem::transmute_copy::<unsafe extern "system" fn() -> isize, T>(&p) })
    }

    let api = unsafe {
        VoskApiInner {
            model_new: sym(h, "vosk_model_new")?,
            model_free: sym(h, "vosk_model_free")?,
            recognizer_new: sym(h, "vosk_recognizer_new")?,
            recognizer_free: sym(h, "vosk_recognizer_free")?,
            recognizer_set_words: sym(h, "vosk_recognizer_set_words")?,
            recognizer_set_partial_words: sym(h, "vosk_recognizer_set_partial_words")?,
            recognizer_set_max_alternatives: sym(h, "vosk_recognizer_set_max_alternatives")?,
            recognizer_accept_waveform_s: sym(h, "vosk_recognizer_accept_waveform_s")?,
            recognizer_partial_result: sym(h, "vosk_recognizer_partial_result")?,
            recognizer_result: sym(h, "vosk_recognizer_result")?,
            recognizer_final_result: sym(h, "vosk_recognizer_final_result")?,
            recognizer_reset: sym(h, "vosk_recognizer_reset")?,
            set_log_level: sym(h, "vosk_set_log_level")?,
            _libs: libs,
        }
    };

    Ok(VoskApi {
        inner: Arc::new(api),
    })
}
