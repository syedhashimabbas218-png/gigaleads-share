//! Bindings to `js/recorder.js`. Browser media APIs (screen capture, MediaRecorder,
//! Picture-in-Picture, OPFS) are much simpler to drive from JavaScript; Leptos owns the UI.
//! On the server these functions exist but are never called.

use serde::Deserialize;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/recorder.js")]
extern "C" {
    #[wasm_bindgen(js_name = initRecorder)]
    pub fn init_recorder();
    #[wasm_bindgen(js_name = setCamera, catch)]
    pub async fn set_camera(on: bool, device_id: String) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = setMicrophone, catch)]
    pub async fn set_microphone(on: bool, device_id: String) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = startRecording, catch)]
    pub async fn start_recording(title: String) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = pauseRecording)]
    pub fn pause_recording();
    #[wasm_bindgen(js_name = resumeRecording)]
    pub fn resume_recording();
    #[wasm_bindgen(js_name = stopRecording, catch)]
    pub async fn stop_recording() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = cancelRecording, catch)]
    pub async fn cancel_recording() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = resetRecorder)]
    pub fn reset_recorder();
    #[wasm_bindgen(js_name = setTouchup, catch)]
    pub async fn set_touchup(name: &str, on: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = copyText, catch)]
    pub async fn copy_text(text: String) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = downloadText)]
    pub fn download_text(filename: &str, text: &str, mime: &str);
    #[wasm_bindgen(js_name = getStored)]
    pub fn get_stored(key: &str) -> String;
    #[wasm_bindgen(js_name = setStored)]
    pub fn set_stored(key: &str, value: &str);
}

/// Snapshot sent by the recorder in each `reel:recorder` event.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RecState {
    pub phase: String,
    pub countdown: u32,
    pub message: Option<String>,
    pub camera_on: bool,
    pub mic_on: bool,
    pub camera_id: String,
    pub mic_id: String,
    pub devices: Vec<Device>,
    pub bubble: String,
    pub video_id: Option<String>,
    pub url: Option<String>,
    pub mime: Option<String>,
    pub uploaded: u32,
    pub pending: u32,
    /// The link was copied to the clipboard when recording finished.
    pub copied: bool,
    pub offline: bool,
    pub elapsed_ms: f64,
    /// Camera touch-ups, remembered per browser.
    pub blur: bool,
    pub light: bool,
    /// "Getting background blur ready…" or why it's unavailable.
    pub touch_note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Device {
    pub id: String,
    /// "camera" or "mic"
    pub kind: String,
    pub label: String,
}
