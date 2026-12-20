use anyhow::{Context, Result, anyhow, ensure};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use std::{
    ffi::{CStr, c_char, c_void},
    fs,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

type Handle = *mut c_void;
type DropHandle = unsafe extern "C" fn(Handle);

#[repr(C)]
struct EngineOptions {
    size: u32,
    backend: u32,
    tensor_cores: u32,
    autotune: u32,
    adapter: *const c_char,
    precision: u32,
    tune_cache: *const c_char,
    compact_memory: u32,
    dxc_path: *const c_char,
}

#[repr(C)]
struct SessionOptions {
    size: u32,
    width: u32,
    height: u32,
    internal_w: u32,
    internal_h: u32,
    k: u32,
    repair: u32,
    render: u32,
    keep_static: u32,
    static_frames: u32,
    static_tolerance: u32,
    fast_render: u32,
    linear_t: u32,
    keep_maps: u32,
    protection_mask: u32,
    tune: *const c_char,
    nearest_source: u32,
    precise_motion: u32,
    precise_budget_ms: f64,
    precise_iterations: u32,
    skip_refine: u32,
    static_cell: u32,
    blend: u32,
    skip_pin: u32,
    contrail: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct StreamOptions {
    size: u32,
    mode: u32,
    cadence: u32,
    scene_cut: f64,
    held_frames: u32,
    held_mean: f64,
    held_max: f64,
    inputs: u32,
    outputs: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct WarpOptions {
    size: u32,
    lock_confirm: u32,
    hfov_deg: f64,
    lock_margin: f32,
    lock_rel: f32,
    lock_still: f32,
    lock_still_rel: f32,
    middles: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Classification {
    pub kind: u32,
    pub mean: f32,
    pub max: f32,
    pub black: u32,
    pub motion: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Push {
    ready: u32,
    base_slot: i32,
    stats_pending: u32,
    start_pts: f64,
    end_pts: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct PacerOptions {
    size: u32,
    pub mode: u32,
    pub factor: u32,
    pub target_fps: f64,
    pub max_factor: u32,
    pub fps_limit: f64,
    pub lookahead: u32,
    pub limit_to_display: u32,
    pub fill_display: u32,
    pub display_headroom: f64,
    pub compute_budget: f64,
    pub delay_floor_ms: f64,
    pub delay_max_ms: f64,
    pub lateness_intervals: f64,
    pub queue_capacity: u32,
    pub pressure_tau_ms: f64,
    pub penalty_up: f64,
    pub penalty_burst: f64,
    pub penalty_min_gap_ms: f64,
    pub penalty_max: u32,
    pub recovery_after_ms: f64,
    pub stall_window_ms: f64,
    pub stall_rate_limit: f64,
    pub settle_ms: f64,
    pub motion_adaptive: u32,
    pub min_present_interval_ms: f64,
    pub playback_rate: f64,
    pub mid_cost_seed_ms: f64,
    pub pair_cost_seed_ms: f64,
    pub gpu_timestamps: u32,
    pub low_latency: u32,
    pub spread: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SourceFrame {
    pub id: u32,
    pub pts_ms: f64,
    pub kind: u32,
    pub has_motion: u32,
    pub motion: f64,
    pub skipped: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Request {
    pub id: u64,
    pub previous: u32,
    pub current: u32,
    pub t: f32,
    pub due_ms: f64,
    pub retime: u32,
    pub probe: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tick {
    pub has_present: u32,
    pub frame_kind: u32,
    pub frame_id: u32,
    pub due_ms: f64,
    pub late_ms: f64,
    pub mid: u32,
    pub fallback: u32,
    pub factor: u32,
    pub dropped: u32,
    pub requests: u32,
}

pub(crate) const STAGE_PAIR: u32 = 0;
pub(crate) const STAGE_MID: u32 = 1;
pub(crate) const STAGE_PRESENT: u32 = 2;

struct Api {
    last_error: unsafe extern "C" fn() -> *const c_char,
    set_gpu_priority: unsafe extern "C" fn(u32) -> i32,
    engine_options: unsafe extern "C" fn(*mut EngineOptions, usize) -> i32,
    create_engine: unsafe extern "C" fn(*const EngineOptions) -> Handle,
    drop_engine: DropHandle,
    engine_info: unsafe extern "C" fn(Handle, *mut c_char, usize) -> i32,
    model_from_bytes:
        unsafe extern "C" fn(*const u8, usize, *const u8, usize, *const u8, usize) -> Handle,
    drop_model: DropHandle,
    session_options: unsafe extern "C" fn(*mut SessionOptions, usize, u32, u32) -> i32,

    stream_options: unsafe extern "C" fn(*mut StreamOptions, usize) -> i32,
    stream_create:
        unsafe extern "C" fn(Handle, Handle, *const SessionOptions, *const StreamOptions) -> Handle,
    stream_destroy: DropHandle,
    stream_add_output: unsafe extern "C" fn(Handle, Handle) -> i32,
    stream_add_input: unsafe extern "C" fn(Handle, Handle) -> i32,
    stream_next_input: unsafe extern "C" fn(Handle, *const u32, usize) -> i32,
    stream_write: unsafe extern "C" fn(Handle, Handle, u32, *const u8, usize) -> i32,
    stream_write_mask: unsafe extern "C" fn(Handle, Handle, *const u8, usize) -> i32,
    stream_classify: unsafe extern "C" fn(Handle, Handle, u32, u32, *mut Classification) -> i32,
    stream_push: unsafe extern "C" fn(Handle, Handle, u32, f64, *mut Push) -> i32,
    stream_push_idle: unsafe extern "C" fn(Handle, Handle, u32, f64, *mut Push) -> i32,
    stream_resolve_stats: unsafe extern "C" fn(Handle, Handle) -> i32,
    stream_generate: unsafe extern "C" fn(Handle, Handle, f32, u32) -> i32,
    stream_read: unsafe extern "C" fn(Handle, Handle, u32, *mut u8, usize) -> i32,
    stream_import_d3d11: unsafe extern "C" fn(Handle, Handle, isize, u32, u32) -> i32,
    stream_import_output_d3d11: unsafe extern "C" fn(Handle, Handle, isize, u32, u32) -> i32,
    d3d11_fence_import: unsafe extern "C" fn(Handle, isize) -> Handle,
    vk_signal: unsafe extern "C" fn(Handle, Handle, u64) -> i32,
    vk_semaphore_destroy: DropHandle,
    stream_warm_up: unsafe extern "C" fn(Handle, Handle) -> i32,
    stream_mouse: unsafe extern "C" fn(Handle, Handle, f64, f64, f64) -> i32,
    stream_set_mouse_captured: unsafe extern "C" fn(Handle, u32) -> i32,
    stream_warp: unsafe extern "C" fn(Handle, Handle, u32, u32, u32, f64) -> i32,
    stream_report: unsafe extern "C" fn(Handle, *mut c_char, usize) -> i32,
    #[cfg(test)]
    engine_report: unsafe extern "C" fn(Handle, *mut c_char, usize) -> i32,
    warp_options: unsafe extern "C" fn(*mut WarpOptions, usize) -> i32,
    stream_set_warp_options: unsafe extern "C" fn(Handle, Handle, *const WarpOptions) -> i32,

    pacer_options: unsafe extern "C" fn(*mut PacerOptions, usize) -> i32,
    pacer_create: unsafe extern "C" fn(*const PacerOptions) -> Handle,
    pacer_destroy: DropHandle,
    pacer_set_options: unsafe extern "C" fn(Handle, f64, *const PacerOptions) -> i32,
    pacer_tick: unsafe extern "C" fn(Handle, f64, *mut Tick) -> i32,
    pacer_poll: unsafe extern "C" fn(Handle, f64, *mut Tick) -> i32,
    pacer_next_due: unsafe extern "C" fn(Handle) -> f64,
    pacer_source_frame: unsafe extern "C" fn(Handle, f64, *const SourceFrame) -> i32,
    pacer_requests: unsafe extern "C" fn(Handle, *mut Request, usize) -> i32,
    pacer_generated: unsafe extern "C" fn(Handle, f64, u64, u32) -> i32,
    pacer_skipped: unsafe extern "C" fn(Handle, u64) -> i32,
    pacer_request_deadline: unsafe extern "C" fn(Handle, u64) -> f64,
    pacer_pair_ready: unsafe extern "C" fn(Handle, f64) -> i32,
    pacer_cost_sample: unsafe extern "C" fn(Handle, f64, u32, f64) -> i32,
    pacer_wants_pair: unsafe extern "C" fn(Handle) -> i32,
    pacer_mode_change: unsafe extern "C" fn(Handle, f64) -> i32,
    pacer_reset: unsafe extern "C" fn(Handle, f64) -> i32,
    pacer_report: unsafe extern "C" fn(Handle, *mut c_char, usize) -> i32,
    pacer_record: unsafe extern "C" fn(Handle, *const c_char) -> i32,
    pacer_trace: unsafe extern "C" fn(Handle, *mut c_char, usize) -> i32,
    _dll: Library,
}

impl Api {
    fn open(path: &Path) -> Result<Self> {
        let absolute = path.canonicalize().with_context(|| {
            format!(
                "FlyHigh is missing at {}. Choose an extracted compatible release in Settings.",
                path.display()
            )
        })?;
        unsafe {
            let dll = Library::load_with_flags(
                &absolute,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .with_context(|| format!("Failed to load FlyHigh library at {}", absolute.display()))?;
            let abi_version: unsafe extern "C" fn(*mut u32, *mut u32) = *dll
                .get(b"fh_abi_version")
                .context(
                    "This FlyHigh release has no C ABI version (fh_abi_version): it is older than 0.11.",
                )?;
            let (mut major, mut minor) = (0, 0);
            abi_version(&mut major, &mut minor);
            ensure!(
                major == ABI_MAJOR && (ABI_MINOR..).contains(&minor),
                "This FlyHigh release speaks C ABI {major}.{minor}; FlyHighScaling needs {ABI_MAJOR}.{ABI_MINOR} or a later 1.x."
            );
            Ok(Self {
                last_error: *dll
                    .get(b"fh_last_error")
                    .context("flyhigh.dll is missing fh_last_error")?,
                set_gpu_priority: *dll
                    .get(b"fh_set_gpu_priority")
                    .context("flyhigh.dll is missing fh_set_gpu_priority")?,
                engine_options: *dll
                    .get(b"fh_engine_options_init")
                    .context("flyhigh.dll is missing fh_engine_options_init")?,
                create_engine: *dll
                    .get(b"fh_engine_create")
                    .context("flyhigh.dll is missing fh_engine_create")?,
                drop_engine: *dll
                    .get(b"fh_engine_destroy")
                    .context("flyhigh.dll is missing fh_engine_destroy")?,
                engine_info: *dll
                    .get(b"fh_engine_info")
                    .context("flyhigh.dll is missing fh_engine_info")?,
                model_from_bytes: *dll
                    .get(b"fh_model_from_bytes")
                    .context("flyhigh.dll is missing fh_model_from_bytes")?,
                drop_model: *dll
                    .get(b"fh_model_destroy")
                    .context("flyhigh.dll is missing fh_model_destroy")?,
                session_options: *dll
                    .get(b"fh_session_options_init")
                    .context("flyhigh.dll is missing fh_session_options_init")?,
                stream_options: *dll
                    .get(b"fh_stream_options_init")
                    .context("flyhigh.dll is missing fh_stream_options_init")?,
                stream_create: *dll
                    .get(b"fh_stream_create")
                    .context("flyhigh.dll is missing fh_stream_create")?,
                stream_destroy: *dll
                    .get(b"fh_stream_destroy")
                    .context("flyhigh.dll is missing fh_stream_destroy")?,
                stream_add_output: *dll
                    .get(b"fh_stream_add_output")
                    .context("flyhigh.dll is missing fh_stream_add_output")?,
                stream_add_input: *dll
                    .get(b"fh_stream_add_input")
                    .context("flyhigh.dll is missing fh_stream_add_input")?,
                stream_next_input: *dll
                    .get(b"fh_stream_next_input")
                    .context("flyhigh.dll is missing fh_stream_next_input")?,
                stream_write: *dll
                    .get(b"fh_stream_write_rgba")
                    .context("flyhigh.dll is missing fh_stream_write_rgba")?,
                stream_write_mask: *dll
                    .get(b"fh_stream_write_mask")
                    .context("flyhigh.dll is missing fh_stream_write_mask")?,
                stream_classify: *dll
                    .get(b"fh_stream_classify")
                    .context("flyhigh.dll is missing fh_stream_classify")?,
                stream_push: *dll
                    .get(b"fh_stream_push")
                    .context("flyhigh.dll is missing fh_stream_push")?,
                stream_push_idle: *dll
                    .get(b"fh_stream_push_idle")
                    .context("flyhigh.dll is missing fh_stream_push_idle")?,
                stream_resolve_stats: *dll
                    .get(b"fh_stream_resolve_stats")
                    .context("flyhigh.dll is missing fh_stream_resolve_stats")?,
                stream_generate: *dll
                    .get(b"fh_stream_generate")
                    .context("flyhigh.dll is missing fh_stream_generate")?,
                stream_read: *dll
                    .get(b"fh_stream_read_rgba")
                    .context("flyhigh.dll is missing fh_stream_read_rgba")?,
                stream_import_d3d11: *dll
                    .get(b"fh_stream_import_d3d11")
                    .context("flyhigh.dll is missing fh_stream_import_d3d11")?,
                stream_import_output_d3d11: *dll
                    .get(b"fh_stream_import_output_d3d11")
                    .context("flyhigh.dll is missing fh_stream_import_output_d3d11")?,
                d3d11_fence_import: *dll
                    .get(b"fh_d3d11_fence_import")
                    .context("flyhigh.dll is missing fh_d3d11_fence_import")?,
                vk_signal: *dll
                    .get(b"fh_vk_signal")
                    .context("flyhigh.dll is missing fh_vk_signal")?,
                vk_semaphore_destroy: *dll
                    .get(b"fh_vk_semaphore_destroy")
                    .context("flyhigh.dll is missing fh_vk_semaphore_destroy")?,
                stream_warm_up: *dll
                    .get(b"fh_stream_warm_up")
                    .context("flyhigh.dll is missing fh_stream_warm_up")?,
                stream_mouse: *dll
                    .get(b"fh_stream_mouse")
                    .context("flyhigh.dll is missing fh_stream_mouse")?,
                stream_set_mouse_captured: *dll
                    .get(b"fh_stream_set_mouse_captured")
                    .context("flyhigh.dll is missing fh_stream_set_mouse_captured")?,
                stream_warp: *dll
                    .get(b"fh_stream_warp")
                    .context("flyhigh.dll is missing fh_stream_warp")?,
                stream_report: *dll
                    .get(b"fh_stream_report_json")
                    .context("flyhigh.dll is missing fh_stream_report_json")?,
                #[cfg(test)]
                engine_report: *dll
                    .get(b"fh_engine_report_json")
                    .context("flyhigh.dll is missing fh_engine_report_json")?,
                warp_options: *dll
                    .get(b"fh_warp_options_init")
                    .context("flyhigh.dll is missing fh_warp_options_init")?,
                stream_set_warp_options: *dll
                    .get(b"fh_stream_set_warp_options")
                    .context("flyhigh.dll is missing fh_stream_set_warp_options")?,
                pacer_options: *dll
                    .get(b"fh_pacer_options_init")
                    .context("flyhigh.dll is missing fh_pacer_options_init")?,
                pacer_create: *dll
                    .get(b"fh_pacer_create")
                    .context("flyhigh.dll is missing fh_pacer_create")?,
                pacer_set_options: *dll
                    .get(b"fh_pacer_set_options")
                    .context("flyhigh.dll is missing fh_pacer_set_options")?,
                pacer_destroy: *dll
                    .get(b"fh_pacer_destroy")
                    .context("flyhigh.dll is missing fh_pacer_destroy")?,
                pacer_tick: *dll
                    .get(b"fh_pacer_tick")
                    .context("flyhigh.dll is missing fh_pacer_tick")?,
                pacer_poll: *dll
                    .get(b"fh_pacer_poll")
                    .context("flyhigh.dll is missing fh_pacer_poll")?,
                pacer_next_due: *dll
                    .get(b"fh_pacer_next_due")
                    .context("flyhigh.dll is missing fh_pacer_next_due")?,
                pacer_source_frame: *dll
                    .get(b"fh_pacer_source_frame")
                    .context("flyhigh.dll is missing fh_pacer_source_frame")?,
                pacer_requests: *dll
                    .get(b"fh_pacer_requests")
                    .context("flyhigh.dll is missing fh_pacer_requests")?,
                pacer_generated: *dll
                    .get(b"fh_pacer_generated")
                    .context("flyhigh.dll is missing fh_pacer_generated")?,
                pacer_skipped: *dll
                    .get(b"fh_pacer_skipped")
                    .context("flyhigh.dll is missing fh_pacer_skipped")?,
                pacer_request_deadline: *dll
                    .get(b"fh_pacer_request_deadline")
                    .context("flyhigh.dll is missing fh_pacer_request_deadline")?,
                pacer_pair_ready: *dll
                    .get(b"fh_pacer_pair_ready")
                    .context("flyhigh.dll is missing fh_pacer_pair_ready")?,
                pacer_cost_sample: *dll
                    .get(b"fh_pacer_cost_sample")
                    .context("flyhigh.dll is missing fh_pacer_cost_sample")?,
                pacer_wants_pair: *dll
                    .get(b"fh_pacer_wants_pair")
                    .context("flyhigh.dll is missing fh_pacer_wants_pair")?,
                pacer_mode_change: *dll
                    .get(b"fh_pacer_mode_change")
                    .context("flyhigh.dll is missing fh_pacer_mode_change")?,
                pacer_reset: *dll
                    .get(b"fh_pacer_reset")
                    .context("flyhigh.dll is missing fh_pacer_reset")?,
                pacer_report: *dll
                    .get(b"fh_pacer_report_json")
                    .context("flyhigh.dll is missing fh_pacer_report_json")?,
                pacer_record: *dll
                    .get(b"fh_pacer_record")
                    .context("flyhigh.dll is missing fh_pacer_record")?,
                pacer_trace: *dll
                    .get(b"fh_pacer_trace_json")
                    .context("flyhigh.dll is missing fh_pacer_trace_json")?,
                _dll: dll,
            })
        }
    }

    fn error(&self, action: &str) -> anyhow::Error {
        let ptr = unsafe { (self.last_error)() };
        let message = if ptr.is_null() {
            std::borrow::Cow::Borrowed("no error message")
        } else {
            unsafe { CStr::from_ptr(ptr) }.to_string_lossy()
        };
        anyhow!("FlyHigh {action}: {message}")
    }

    fn check(&self, result: i32, action: &str) -> Result<i32> {
        if result < 0 {
            Err(self.error(action))
        } else {
            Ok(result)
        }
    }

    fn json(&self, write: impl Fn(*mut c_char, usize) -> i32) -> String {
        Self::json_into(&mut Vec::new(), write)
    }

    /// Like `json`, but reuses the caller's scratch buffer: the pacer
    /// report is read several times a second and a fresh zeroed 64 KiB
    /// allocation each time is pure overhead. The buffer grows only
    /// when the engine asks for more room, and a buffer that grew
    /// past `SCRATCH_KEEP` for one huge report is dropped instead of
    /// being pinned for the stream's whole life; the next call
    /// starts from a fresh 64 KiB.
    fn json_into(scratch: &mut Vec<u8>, write: impl Fn(*mut c_char, usize) -> i32) -> String {
        const SCRATCH_KEEP: usize = 4 * 1024 * 1024;
        const MAX_SIZE: usize = 16 * 1024 * 1024;
        let mut size = scratch.len().clamp(64 * 1024, MAX_SIZE);
        let written = loop {
            if scratch.len() < size {
                scratch.resize(size, 0);
            }
            let written = write(scratch.as_mut_ptr().cast(), size);
            if (written > 0 && written as usize <= size) || size >= MAX_SIZE {
                break written;
            }
            size = (size * 4).max(written.max(0) as usize).min(MAX_SIZE);
        };
        let text = if written <= 0 || written as usize > size {
            crate::diagnostics::event(
                "warn",
                "engine.json_failed",
                None,
                format!("FlyHigh JSON call returned {written} for a {size}-byte buffer"),
            );
            String::new()
        } else {
            String::from_utf8_lossy(&scratch[..written as usize])
                .trim_end_matches('\0')
                .to_string()
        };
        if scratch.len() > SCRATCH_KEEP {
            *scratch = Vec::new();
        }
        text
    }
}

struct Resource {
    raw: NonNull<c_void>,
    destroy: DropHandle,
}
impl Resource {
    fn new(raw: Handle, destroy: DropHandle, api: &Api, action: &str) -> Result<Self> {
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| api.error(action))?,
            destroy,
        })
    }

    fn as_ptr(&self) -> Handle {
        self.raw.as_ptr()
    }
}
impl Drop for Resource {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.as_ptr()) };
    }
}

pub(crate) struct Runtime {
    models: [Resource; 3],
    engine: Resource,
    api: Api,
    root: PathBuf,
    adapter: Option<String>,
    pub(crate) info: String,
}

unsafe impl Send for Runtime {}
unsafe impl Sync for Runtime {}

pub(crate) struct Fence {
    handle: Resource,
    runtime: Arc<Runtime>,
}

unsafe impl Send for Fence {}

impl Fence {
    pub(crate) fn signal(&self, value: u64) -> Result<()> {
        let api = &self.runtime.api;
        api.check(
            unsafe { (api.vk_signal)(self.runtime.engine.as_ptr(), self.handle.as_ptr(), value) },
            "fence signal",
        )
        .map(drop)
    }
}

static CURRENT_RUNTIME: Mutex<Option<Arc<Runtime>>> = Mutex::new(None);

static ADAPTER: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn set_adapter(adapter: Option<String>) {
    *ADAPTER.lock().unwrap() = adapter;
}

impl Runtime {
    #[cfg(test)]
    pub(crate) fn report(&self) -> String {
        let api = &self.api;
        api.json(|buffer, cap| unsafe { (api.engine_report)(self.engine.as_ptr(), buffer, cap) })
    }

    pub(crate) fn import_d3d11_fence(self: &Arc<Self>, handle: isize) -> Result<Fence> {
        let raw = unsafe { (self.api.d3d11_fence_import)(self.engine.as_ptr(), handle) };
        Ok(Fence {
            handle: Resource::new(
                raw,
                self.api.vk_semaphore_destroy,
                &self.api,
                "fence import",
            )?,
            runtime: self.clone(),
        })
    }

    pub(crate) fn is_loaded(root: &Path) -> bool {
        let adapter = ADAPTER.lock().unwrap().clone();
        CURRENT_RUNTIME
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|runtime| runtime.root == root && runtime.adapter == adapter)
    }

    pub(crate) fn shared(root: &Path) -> Result<Arc<Self>> {
        let adapter = ADAPTER.lock().unwrap().clone();
        let mut current = CURRENT_RUNTIME.lock().unwrap();
        if let Some(runtime) = current.as_ref()
            && runtime.root == root
            && runtime.adapter == adapter
        {
            return Ok(runtime.clone());
        }
        *current = None;
        let runtime = Arc::new(Self::open(root, adapter)?);
        *current = Some(runtime.clone());
        Ok(runtime)
    }

    fn open(root: &Path, adapter: Option<String>) -> Result<Self> {
        let api = Api::open(&root.join("lib/flyhigh.dll"))?;
        let tune_cache = crate::preferences::folder()
            .ok()
            .map(|folder| folder.join("tune"))
            .and_then(|path| fs::create_dir_all(&path).ok().map(|()| path))
            .and_then(|path| std::ffi::CString::new(path.to_string_lossy().as_bytes()).ok());
        let selector = adapter.as_deref().map(std::ffi::CString::new).transpose()?;
        unsafe {
            let mut options: EngineOptions = std::mem::zeroed();
            api.check(
                (api.engine_options)(&mut options, size_of::<EngineOptions>()),
                "engine options",
            )?;
            options.backend = match std::env::var("FLYHIGHSCALING_BACKEND").as_deref() {
                Ok("dx12") => 2,
                _ => 1,
            };
            if std::env::var("FLYHIGHSCALING_TENSOR_CORES").as_deref() == Ok("0") {
                options.tensor_cores = 0;
            }
            match std::env::var("FLYHIGHSCALING_PRECISION").as_deref() {
                Ok("f16") => options.precision = 1,
                Ok("f32") => options.precision = 2,
                _ => {}
            }
            if let Some(selector) = &selector {
                options.adapter = selector.as_ptr();
            }
            if let Some(cache) = &tune_cache {
                options.tune_cache = cache.as_ptr();
            } else {
                options.autotune = 0;
            }
            let mut raw = (api.create_engine)(&options);
            if raw.is_null() && options.backend == 1 {
                let vulkan = api.error("initialization");
                crate::diagnostics::event(
                    "warn",
                    "engine.vulkan_failed",
                    None,
                    format!("{vulkan:#}; trying FlyHigh's own backend"),
                );
                options.backend = 0;
                raw = (api.create_engine)(&options);
            }
            let engine = Resource::new(raw, api.drop_engine, &api, "initialization")?;
            let load = |folder: &str| -> Result<Resource> {
                let folder = root.join(folder);
                let (graph, manifest, weights) = (
                    fs::read(folder.join("graph.json"))?,
                    fs::read(folder.join("flyhighfg.json"))?,
                    fs::read(folder.join("flyhighfg.bin"))?,
                );
                Resource::new(
                    (api.model_from_bytes)(
                        graph.as_ptr(),
                        graph.len(),
                        manifest.as_ptr(),
                        manifest.len(),
                        weights.as_ptr(),
                        weights.len(),
                    ),
                    api.drop_model,
                    &api,
                    "model load",
                )
            };
            let [full, light, first] = Network::ALL.map(|network| load(network.folder()));
            let models = [full?, light?, first?];
            let info = api.json(|buffer, cap| (api.engine_info)(engine.as_ptr(), buffer, cap));
            Ok(Self {
                models,
                engine,
                api,
                root: root.to_path_buf(),
                adapter,
                info,
            })
        }
    }

    pub(crate) fn set_gpu_priority(&self, realtime: bool) -> Result<bool> {
        let set = unsafe { (self.api.set_gpu_priority)(u32::from(realtime)) };
        self.api.check(set, "GPU priority").map(|set| set == 1)
    }

    pub(crate) fn pacer_defaults(&self) -> Result<PacerOptions> {
        unsafe {
            let mut options: PacerOptions = std::mem::zeroed();
            self.api.check(
                (self.api.pacer_options)(&mut options, size_of::<PacerOptions>()),
                "pacer options",
            )?;
            Ok(options)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Network {
    Full,
    Light,
    First,
}

impl Network {
    const ALL: [Self; 3] = [Self::Full, Self::Light, Self::First];

    fn folder(self) -> &'static str {
        match self {
            Self::Full => "models/flyhighfg2",
            Self::Light => "models/flyhighfg2s",
            Self::First => "models",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Full => "FlyHighFG2",
            Self::Light => "FlyHighFG2s",
            Self::First => "FlyHighFG",
        }
    }
}

static OUTGROWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[must_use]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Warm {
    Ready,
    Outgrown,
}

pub(crate) fn internal_size(quality: crate::preferences::Quality, size: (u32, u32)) -> (u32, u32) {
    use crate::preferences::Quality;
    let short = size.0.min(size.1);
    #[cfg(test)]
    let test_lines: Option<u32> = std::env::var("FLYHIGHSCALING_TEST_FAST_LINES")
        .ok()
        .and_then(|lines| lines.parse().ok());
    #[cfg(not(test))]
    let test_lines: Option<u32> = None;
    let fast_lines = test_lines.unwrap_or((short * 352 / 1080).clamp(264, 352));
    let at_lines = |lines: u32| {
        let scaled = |side: u32| {
            let side =
                (u64::from(side) * u64::from(lines) + u64::from(short) / 2) / u64::from(short);
            ((side as u32 + 4) / 8 * 8).max(32)
        };
        (scaled(size.0), scaled(size.1))
    };
    match quality {
        Quality::Fast if short > fast_lines => at_lines(fast_lines),
        Quality::Normal if short > NORMAL_LINES && size.0.max(size.1) <= 960 => {
            at_lines(NORMAL_LINES)
        }
        _ => (0, 0),
    }
}

const NORMAL_LINES: u32 = 480;

fn choose_model(
    runtime: &Runtime,
    size: (u32, u32),
    generation: &crate::preferences::Generation,
) -> (Network, Option<String>) {
    use crate::preferences::{Model, Quality};
    match generation.model {
        _ if generation.warp_only() => (Network::Light, None),
        Model::Light => (Network::Light, None),
        Model::Full => (Network::Full, None),
        Model::First => (Network::First, None),
        Model::Auto if generation.quality == Quality::Fast => (Network::Light, None),
        Model::Auto => {
            if internal_size(generation.quality, size) != (0, 0)
                || size.0.max(size.1) <= 960
                || size.1 <= NORMAL_LINES
            {
                return (Network::Full, None);
            }
            let key = format!(
                "{:?} {size:?} {:?} {}",
                runtime.adapter,
                generation.quality,
                generation.stage_budget_ms()
            );
            if OUTGROWN.lock().unwrap().contains(&key) {
                (Network::Light, None)
            } else {
                (Network::Full, Some(key))
            }
        }
    }
}

pub(crate) fn crosshair_mask((width, height): (u32, u32)) -> Vec<u8> {
    let scale = height as f32 / 1080.;
    let arm = ((24. * scale).round() as i64).max(8);
    let half = ((4. * scale).round() as i64).max(2);
    let (cx, cy) = (i64::from(width) / 2, i64::from(height) / 2);
    let mut mask = vec![0_u8; width as usize * height as usize];
    for y in (cy - arm).max(0)..(cy + arm + 1).min(i64::from(height)) {
        for x in (cx - arm).max(0)..(cx + arm + 1).min(i64::from(width)) {
            let (dx, dy) = ((x - cx).abs(), (y - cy).abs());
            if dx <= half || dy <= half {
                mask[y as usize * width as usize + x as usize] = 255;
            }
        }
    }
    mask
}

const WARP_OUTPUTS: usize = 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Held {
    Input { slot: u32, pts_ms: f64 },
    Output { slot: u32, write: u64 },
}

/// Per-slot bookkeeping on the push/generate/warp path. Engine slot
/// ids are small dense indices in practice, so the common case is a
/// Vec indexed by slot instead of a hash lookup per frame; a slot
/// beyond the dense range still works through the sparse fallback,
/// so nothing here assumes the engine's numbering.
#[derive(Default)]
struct SlotMap<T> {
    dense: Vec<Option<T>>,
    sparse: std::collections::HashMap<u32, T>,
}

const DENSE_SLOTS: u32 = 256;

impl<T: Copy> SlotMap<T> {
    fn get(&self, slot: u32) -> Option<T> {
        if slot < DENSE_SLOTS {
            self.dense.get(slot as usize).copied().flatten()
        } else {
            self.sparse.get(&slot).copied()
        }
    }

    fn insert(&mut self, slot: u32, value: T) {
        if slot < DENSE_SLOTS {
            if self.dense.len() <= slot as usize {
                self.dense.resize(slot as usize + 1, None);
            }
            self.dense[slot as usize] = Some(value);
        } else {
            self.sparse.insert(slot, value);
        }
    }
}

pub(crate) struct Stream {
    handle: Resource,
    runtime: Arc<Runtime>,
    pub(crate) size: (u32, u32),
    outputs: Vec<u32>,
    own_outputs: usize,
    next_output: usize,
    writes: SlotMap<u64>,
    written: u64,
    pushed: SlotMap<f64>,
    warping: bool,
    model: Network,
    outgrows: Option<String>,
}

unsafe impl Send for Stream {}

impl Stream {
    pub(crate) fn new(
        runtime: Arc<Runtime>,
        size: (u32, u32),
        generation: &crate::preferences::Generation,
        content: crate::preferences::Content,
    ) -> Result<Self> {
        let mut stream = Self::cold(runtime.clone(), size, generation, content)?;
        if stream.warm_up()? == Warm::Outgrown {
            stream = Self::cold(runtime, size, generation, content)?;
            let _ = stream.warm_up()?;
        }
        Ok(stream)
    }

    pub(crate) fn warm_up(&mut self) -> Result<Warm> {
        let api = self.api();
        api.check(
            unsafe { (api.stream_warm_up)(self.handle.as_ptr(), self.engine()) },
            "warm-up",
        )?;
        let Some(key) = self.outgrows.take() else {
            return Ok(Warm::Ready);
        };
        let lines = self.network().map_or(NORMAL_LINES, |(_, lines)| lines);
        if lines >= NORMAL_LINES {
            return Ok(Warm::Ready);
        }
        OUTGROWN.lock().unwrap().push(key);
        Ok(Warm::Outgrown)
    }

    pub(crate) fn model(&self) -> &'static str {
        self.model.name()
    }

    pub(crate) fn network(&self) -> Option<(u32, u32)> {
        let report: serde_json::Value = serde_json::from_str(&self.report()).ok()?;
        let side = |key: &str| report[key].as_u64().map(|side| side as u32);
        side("internal_width").zip(side("internal_height"))
    }

    pub(crate) fn cold(
        runtime: Arc<Runtime>,
        size: (u32, u32),
        generation: &crate::preferences::Generation,
        content: crate::preferences::Content,
    ) -> Result<Self> {
        use crate::preferences::Content;
        let api = &runtime.api;
        unsafe {
            let mut session: SessionOptions = std::mem::zeroed();
            api.check(
                (api.session_options)(&mut session, size_of::<SessionOptions>(), size.0, size.1),
                "session options",
            )?;
            let (model, outgrows) = choose_model(&runtime, size, generation);
            let maximum = generation.quality == crate::preferences::Quality::Maximum
                && model != Network::Light;
            session.fast_render = 1;
            session.linear_t =
                u32::from(std::env::var("FLYHIGHSCALING_LINEAR_T").as_deref() != Ok("0"));
            session.precise_motion = if maximum { 2 } else { 0 };
            session.precise_budget_ms = generation.stage_budget_ms();
            if maximum && u64::from(size.0) * u64::from(size.1) > 5_000_000 {
                session.precise_iterations = 3;
            }
            session.blend = match generation.blend {
                crate::preferences::Blend::Regions => 0,
                crate::preferences::Blend::Pixels => 1,
                crate::preferences::Blend::Soft => 2,
            };
            session.skip_pin = u32::from(!generation.pin_hud);
            session.contrail = match generation.motion_path {
                crate::preferences::MotionPath::Auto => 0,
                crate::preferences::MotionPath::Curved => 1,
                crate::preferences::MotionPath::Straight => 2,
            };
            #[cfg(test)]
            if let Some(budget) = std::env::var("FLYHIGHSCALING_TEST_PRECISE_BUDGET")
                .ok()
                .and_then(|budget| budget.parse().ok())
            {
                session.precise_budget_ms = budget;
            }
            let crosshair = generation.protect_crosshair && content == Content::Game;
            session.protection_mask = u32::from(crosshair);
            #[cfg(test)]
            for (name, field) in [
                ("FLYHIGHSCALING_TEST_FAST_RENDER", &mut session.fast_render),
                (
                    "FLYHIGHSCALING_TEST_PRECISE_MOTION",
                    &mut session.precise_motion,
                ),
            ] {
                if let Some(value) = std::env::var(name).ok().and_then(|v| v.parse().ok()) {
                    *field = value;
                }
            }
            #[cfg(test)]
            {
                session.linear_t &= session.fast_render;
            }
            (session.internal_w, session.internal_h) = internal_size(generation.quality, size);
            session.keep_static = u32::from(generation.keep_static);
            session.static_frames = generation.static_frames;
            session.k = 0;
            session.repair = match generation.repair {
                crate::preferences::Repair::Off => 0,
                crate::preferences::Repair::Safe => 1,
                crate::preferences::Repair::Strong => 2,
            };
            let mut options: StreamOptions = std::mem::zeroed();
            api.check(
                (api.stream_options)(&mut options, size_of::<StreamOptions>()),
                "stream options",
            )?;
            if matches!(content, Content::Video | Content::Anime) {
                options.mode = 1;
                options.cadence = u32::from(content == Content::Anime);
            }
            options.inputs = 0;
            options.outputs = 0;
            let handle = Resource::new(
                (api.stream_create)(
                    runtime.engine.as_ptr(),
                    runtime.models[model as usize].as_ptr(),
                    &session,
                    &options,
                ),
                api.stream_destroy,
                api,
                "stream creation",
            )?;
            let stream = Self {
                handle,
                runtime: runtime.clone(),
                size,
                outputs: Vec::new(),
                own_outputs: if generation.camera_warp {
                    WARP_OUTPUTS.max(generation.factor_ceiling() as usize + 2)
                } else {
                    1
                },
                next_output: 0,
                writes: SlotMap::default(),
                written: 0,
                pushed: SlotMap::default(),
                warping: false,
                model,
                outgrows,
            };
            if crosshair {
                stream.write_mask(&crosshair_mask(size))?;
            }
            if generation.camera_warp {
                let mut warp: WarpOptions = std::mem::zeroed();
                api.check(
                    (api.warp_options)(&mut warp, size_of::<WarpOptions>()),
                    "warp options",
                )?;
                warp.hfov_deg = f64::from(generation.warp_fov);
                warp.middles = u32::from(generation.mouse_path);
                api.check(
                    (api.stream_set_warp_options)(
                        stream.handle.as_ptr(),
                        runtime.engine.as_ptr(),
                        &warp,
                    ),
                    "warp options",
                )?;
            }
            Ok(stream)
        }
    }

    fn api(&self) -> &Api {
        &self.runtime.api
    }

    fn engine(&self) -> Handle {
        self.runtime.engine.as_ptr()
    }

    pub(crate) fn write_rgba(&mut self, rgba: &[u8]) -> Result<u32> {
        let length = self.size.0 as usize * self.size.1 as usize * 4;
        ensure!(rgba.len() == length, "Frame size does not match the stream");
        let api = self.api();
        unsafe {
            let slot = match (api.stream_next_input)(self.handle.as_ptr(), std::ptr::null(), 0) {
                -1 => api.check(
                    (api.stream_add_input)(self.handle.as_ptr(), self.engine()),
                    "input slot",
                )?,
                slot => api.check(slot, "input slot")?,
            } as u32;
            api.check(
                (api.stream_write)(
                    self.handle.as_ptr(),
                    self.engine(),
                    slot,
                    rgba.as_ptr(),
                    rgba.len(),
                ),
                "frame upload",
            )?;
            Ok(slot)
        }
    }

    pub(crate) fn classify(&mut self, previous: u32, slot: u32) -> Result<Option<Classification>> {
        let mut out = Classification::default();
        let api = self.api();
        let result = unsafe {
            (api.stream_classify)(
                self.handle.as_ptr(),
                self.engine(),
                previous,
                slot,
                &mut out,
            )
        };
        Ok((api.check(result, "classification")? == 1).then_some(out))
    }

    pub(crate) fn write_mask(&self, mask: &[u8]) -> Result<()> {
        let api = self.api();
        unsafe {
            api.check(
                (api.stream_write_mask)(
                    self.handle.as_ptr(),
                    self.runtime.engine.as_ptr(),
                    mask.as_ptr(),
                    mask.len(),
                ),
                "crosshair mask",
            )?;
        }
        Ok(())
    }

    pub(crate) fn push(&mut self, slot: u32, pts_ms: f64, idle: bool) -> Result<()> {
        let mut out = Push::default();
        let api = self.api();
        let push = if idle {
            api.stream_push_idle
        } else {
            api.stream_push
        };
        unsafe {
            api.check(
                push(self.handle.as_ptr(), self.engine(), slot, pts_ms, &mut out),
                "pair",
            )?;
            if out.stats_pending != 0 {
                api.check(
                    (api.stream_resolve_stats)(self.handle.as_ptr(), self.engine()),
                    "statistics",
                )?;
            }
        }
        self.pushed.insert(slot, pts_ms);
        Ok(())
    }

    pub(crate) fn import_d3d11(&mut self, handle: isize) -> Result<u32> {
        let api = self.api();
        let slot = api.check(
            unsafe {
                (api.stream_import_d3d11)(
                    self.handle.as_ptr(),
                    self.engine(),
                    handle,
                    self.size.0,
                    self.size.1,
                )
            },
            "texture import",
        )?;
        Ok(slot as u32)
    }

    pub(crate) fn import_output(&mut self, handle: isize) -> Result<u32> {
        let api = self.api();
        let slot = api.check(
            unsafe {
                (api.stream_import_output_d3d11)(
                    self.handle.as_ptr(),
                    self.engine(),
                    handle,
                    self.size.0,
                    self.size.1,
                )
            },
            "output import",
        )?;
        Ok(slot as u32)
    }

    pub(crate) fn generate_slot(&mut self, t: f32) -> Result<Option<u32>> {
        let out = self.own_output()?;
        Ok(self.generate_into(t, out)?.then_some(out))
    }

    fn own_output(&mut self) -> Result<u32> {
        if self.outputs.len() < self.own_outputs {
            let api = self.api();
            let slot = api.check(
                unsafe { (api.stream_add_output)(self.handle.as_ptr(), self.engine()) },
                "output allocation",
            )?;
            self.outputs.push(slot as u32);
        }
        let out = self.outputs[self.next_output % self.outputs.len()];
        self.next_output = (self.next_output + 1) % self.own_outputs;
        Ok(out)
    }

    pub(crate) fn generate_into(&mut self, t: f32, out: u32) -> Result<bool> {
        let api = self.api();
        let written = api.check(
            unsafe { (api.stream_generate)(self.handle.as_ptr(), self.engine(), t, out) },
            "interpolation",
        )?;
        self.written += 1;
        self.writes.insert(out, self.written);
        Ok(written == 1)
    }

    pub(crate) fn held_output(&self, out: u32) -> Option<Held> {
        self.writes
            .get(out)
            .map(|write| Held::Output { slot: out, write })
    }

    pub(crate) fn mouse(&mut self, t_ms: f64, dx: f64, dy: f64) -> Result<()> {
        self.warping = true;
        let api = self.api();
        api.check(
            unsafe { (api.stream_mouse)(self.handle.as_ptr(), self.engine(), t_ms, dx, dy) },
            "mouse input",
        )
        .map(drop)
    }

    pub(crate) fn set_mouse_captured(&mut self, captured: bool) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.stream_set_mouse_captured)(self.handle.as_ptr(), u32::from(captured)) },
            "mouse capture",
        )
        .map(drop)
    }

    pub(crate) fn warp_into(&mut self, frame: Held, now_ms: f64, out: u32) -> Result<bool> {
        if !self.warping {
            return Ok(false);
        }
        let (output, slot) = match frame {
            Held::Input { slot, pts_ms } => {
                if self.pushed.get(slot) != Some(pts_ms) {
                    return Ok(false);
                }
                (0, slot)
            }
            Held::Output { slot, write } => {
                if self.writes.get(slot) != Some(write) {
                    return Ok(false);
                }
                (1, slot)
            }
        };
        let api = self.api();
        let written = api.check(
            unsafe {
                (api.stream_warp)(
                    self.handle.as_ptr(),
                    self.engine(),
                    output,
                    slot,
                    out,
                    now_ms,
                )
            },
            "camera warp",
        )?;
        self.written += 1;
        self.writes.insert(out, self.written);
        Ok(written == 1)
    }

    pub(crate) fn report(&self) -> String {
        let api = self.api();
        api.json(|buffer, cap| unsafe { (api.stream_report)(self.handle.as_ptr(), buffer, cap) })
    }

    pub(crate) fn read(&self, out: u32) -> Result<Vec<u8>> {
        let api = self.api();
        unsafe {
            let mut pixels = vec![0_u8; self.size.0 as usize * self.size.1 as usize * 4];
            let length = (api.stream_read)(
                self.handle.as_ptr(),
                self.engine(),
                out,
                pixels.as_mut_ptr(),
                pixels.len(),
            );
            ensure!(
                length == pixels.len() as i32,
                "{}",
                api.error("frame download")
            );
            Ok(pixels)
        }
    }
}

pub(crate) struct Pacer {
    handle: Resource,
    runtime: Arc<Runtime>,
    requests: Vec<Request>,
    options: PacerOptions,
    report_scratch: Vec<u8>,
    /// How long the real `fh_pacer_report_json` call takes, so the
    /// cost of reading the report is measured, not guessed. Atomics
    /// because diagnostics reads them while the report path writes.
    report_calls: AtomicU64,
    report_sum_us: AtomicU64,
    report_max_us: AtomicU64,
}

unsafe impl Send for Pacer {}

impl Pacer {
    pub(crate) fn new(runtime: Arc<Runtime>, options: &PacerOptions) -> Result<Self> {
        let api = &runtime.api;
        let handle = Resource::new(
            unsafe { (api.pacer_create)(options) },
            api.pacer_destroy,
            api,
            "pacer creation",
        )?;
        Ok(Self {
            handle,
            runtime,
            // Queue 40 plus a lookahead pair of 31 at x32 video
            // overflows 64, and the overflow was silently cut.
            requests: vec![Request::default(); 128],
            options: *options,
            report_scratch: Vec::new(),
            report_calls: AtomicU64::new(0),
            report_sum_us: AtomicU64::new(0),
            report_max_us: AtomicU64::new(0),
        })
    }

    pub(crate) fn options(&self) -> PacerOptions {
        self.options
    }

    pub(crate) fn set_options(&mut self, now_ms: f64, options: &PacerOptions) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_set_options)(self.handle.as_ptr(), now_ms, options) },
            "options",
        )?;
        self.options = *options;
        Ok(())
    }

    fn api(&self) -> &Api {
        &self.runtime.api
    }

    pub(crate) fn tick(&mut self, now_ms: f64) -> Result<Tick> {
        let mut tick = Tick::default();
        let api = self.api();
        api.check(
            unsafe { (api.pacer_tick)(self.handle.as_ptr(), now_ms, &mut tick) },
            "tick",
        )?;
        Ok(tick)
    }

    pub(crate) fn poll(&mut self, now_ms: f64) -> Result<Tick> {
        let api = self.api();
        let mut tick = Tick::default();
        api.check(
            unsafe { (api.pacer_poll)(self.handle.as_ptr(), now_ms, &mut tick) },
            "pacer poll",
        )?;
        Ok(tick)
    }

    pub(crate) fn next_due(&self) -> Option<f64> {
        let api = self.api();
        let due = unsafe { (api.pacer_next_due)(self.handle.as_ptr()) };
        due.is_finite().then_some(due)
    }

    pub(crate) fn source_frame(&mut self, now_ms: f64, frame: &SourceFrame) -> Result<i32> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_source_frame)(self.handle.as_ptr(), now_ms, frame) },
            "source frame",
        )
    }

    pub(crate) fn requests(&mut self) -> Result<Vec<Request>> {
        let api = &self.runtime.api;
        let count = api.check(
            unsafe {
                (api.pacer_requests)(
                    self.handle.as_ptr(),
                    self.requests.as_mut_ptr(),
                    self.requests.len(),
                )
            },
            "requests",
        )? as usize;
        Ok(self.requests[..count.min(self.requests.len())].to_vec())
    }

    pub(crate) fn generated(&mut self, now_ms: f64, request: u64, output: u32) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_generated)(self.handle.as_ptr(), now_ms, request, output) },
            "generated",
        )
        .map(drop)
    }

    pub(crate) fn skipped(&mut self, request: u64) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_skipped)(self.handle.as_ptr(), request) },
            "skipped",
        )
        .map(drop)
    }

    pub(crate) fn request_deadline(&self, request: u64) -> f64 {
        let api = self.api();
        let ms = unsafe { (api.pacer_request_deadline)(self.handle.as_ptr(), request) };
        if ms.is_finite() && ms >= 0.0 {
            ms
        } else {
            f64::NEG_INFINITY
        }
    }

    pub(crate) fn pair_ready(&mut self, now_ms: f64) -> Result<usize> {
        let api = self.api();
        let count = api.check(
            unsafe { (api.pacer_pair_ready)(self.handle.as_ptr(), now_ms) },
            "pair ready",
        )?;
        Ok(count as usize)
    }

    pub(crate) fn cost_sample(&mut self, now_ms: f64, stage: u32, ms: f64) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_cost_sample)(self.handle.as_ptr(), now_ms, stage, ms) },
            "cost sample",
        )
        .map(drop)
    }

    pub(crate) fn wants_pair(&self) -> Result<bool> {
        let api = self.api();
        let wants = unsafe { (api.pacer_wants_pair)(self.handle.as_ptr()) };
        Ok(api.check(wants, "wants pair")? == 1)
    }

    pub(crate) fn mode_change(&mut self, now_ms: f64) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_mode_change)(self.handle.as_ptr(), now_ms) },
            "mode change",
        )
        .map(drop)
    }

    pub(crate) fn reset(&mut self, now_ms: f64) -> Result<()> {
        let api = self.api();
        api.check(
            unsafe { (api.pacer_reset)(self.handle.as_ptr(), now_ms) },
            "reset",
        )
        .map(drop)
    }

    pub(crate) fn report(&mut self) -> String {
        let started = Instant::now();
        let (pacer_report, handle) = (self.api().pacer_report, self.handle.as_ptr());
        let report = Api::json_into(&mut self.report_scratch, |buffer, cap| unsafe {
            pacer_report(handle, buffer, cap)
        });
        let us = started.elapsed().as_micros() as u64;
        self.report_calls.fetch_add(1, Ordering::Relaxed);
        self.report_sum_us.fetch_add(us, Ordering::Relaxed);
        self.report_max_us.fetch_max(us, Ordering::Relaxed);
        report
    }

    /// (calls, mean ms, max ms) of the report FFI call above.
    pub(crate) fn report_timing(&self) -> (u64, f64, f64) {
        let calls = self.report_calls.load(Ordering::Relaxed);
        let mean = if calls > 0 {
            self.report_sum_us.load(Ordering::Relaxed) as f64 / calls as f64 / 1000.0
        } else {
            0.0
        };
        (
            calls,
            mean,
            self.report_max_us.load(Ordering::Relaxed) as f64 / 1000.0,
        )
    }

    pub(crate) fn record(&mut self, host: &str) -> Result<()> {
        let api = self.api();
        let host = std::ffi::CString::new(host)?;
        api.check(
            unsafe { (api.pacer_record)(self.handle.as_ptr(), host.as_ptr()) },
            "recording",
        )
        .map(drop)
    }

    pub(crate) fn trace(&self) -> String {
        let api = self.api();
        api.json(|buffer, cap| unsafe { (api.pacer_trace)(self.handle.as_ptr(), buffer, cap) })
    }
}

pub(crate) const FLYHIGH_VERSION: &str = "0.24.0";

const ABI_MAJOR: u32 = 1;
const ABI_MINOR: u32 = 11;

#[derive(Clone)]
pub(crate) struct EngineInstallation {
    pub(crate) root: PathBuf,
    pub(crate) version: String,
}

impl EngineInstallation {
    pub(crate) fn find() -> Result<Self> {
        // Debug builds only: in release the variable must not be a
        // way to point the shipped exe at an arbitrary flyhigh.dll.
        #[cfg(debug_assertions)]
        if let Some(root) = std::env::var_os("FLYHIGHSCALING_ENGINE") {
            return Self::inspect(Path::new(&root), "custom");
        }
        #[cfg(not(debug_assertions))]
        if std::env::var_os("FLYHIGHSCALING_ENGINE").is_some() {
            crate::diagnostics::event(
                "warn",
                "engine.env_ignored",
                None,
                "FLYHIGHSCALING_ENGINE is ignored in release builds",
            );
        }
        let executable = std::env::current_exe()?;
        let folder = executable
            .parent()
            .context("FlyHighScaling's folder is unknown")?;
        let found = Self::inspect(&folder.join("flyhigh"), FLYHIGH_VERSION);
        match folder.parent().filter(|parent| parent.ends_with("target")) {
            Some(target) => found.or_else(|_| {
                Self::inspect(
                    &target.with_file_name("runtime").join("flyhigh"),
                    FLYHIGH_VERSION,
                )
            }),
            None => found,
        }
    }

    pub(crate) fn inspect(root: &Path, version: &str) -> Result<Self> {
        let models = Network::ALL.into_iter().flat_map(|network| {
            ["graph.json", "flyhighfg.json", "flyhighfg.bin"]
                .map(|file| format!("{}/{file}", network.folder()))
        });
        for file in std::iter::once("lib/flyhigh.dll".to_owned()).chain(models) {
            ensure!(
                root.join(&file).is_file(),
                "FlyHigh is missing from {}: {file} is not there. Extract the whole FlyHighScaling archive again.",
                root.display()
            );
        }
        Ok(Self {
            root: std::path::absolute(root)?,
            version: version.into(),
        })
    }

    pub(crate) fn forget_downloads() {
        let Ok(data) = crate::preferences::folder() else {
            return;
        };
        let engines = data.join("engines");
        let removed = (engines.exists(), fs::remove_dir_all(&engines));
        let _ = fs::remove_file(data.join("engine.txt"));
        match removed {
            (true, Ok(())) => crate::diagnostics::event(
                "info",
                "engine.downloads_removed",
                None,
                engines.display().to_string(),
            ),
            (true, Err(error)) => crate::diagnostics::event(
                "warn",
                "engine.downloads_kept",
                None,
                format!("{}: {error}", engines.display()),
            ),
            (false, _) => {}
        }
    }
}

#[cfg(test)]
mod tests;
