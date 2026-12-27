//! Sound (Core Audio): volume and mute of the default playback device or microphone, the list of devices with choosing the
//! default one, and the volume of every app that plays sound. Every call asks for the default device again, so a device change
//! in Windows is followed. All calls come from the UI thread, which initializes COM in `init`.
use std::{cell::RefCell, ptr::null, rc::Rc};

pub mod app_out;
pub use winrust_common::audio::{Dev, default_name, devices, set_default};
use winrust_common::audio::{default_device, filter_app_volumes, render_sessions};
use windows::Win32::{
    Media::Audio::{Endpoints::IAudioEndpointVolume, IAudioSessionControl2, ISimpleAudioVolume},
    System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoInitializeEx},
};

pub fn init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// What a volume slider controls.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src {
    Out,
    Mic,
    /// One app's sessions (pid 0: system sounds, on the default playback device).
    App(u32),
}

fn endpoint(mic: bool) -> Option<IAudioEndpointVolume> {
    unsafe { default_device(mic)?.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() }
}

// ---- apps ----

thread_local! {
    static SESSIONS: RefCell<Option<Rc<Vec<(bool, IAudioSessionControl2)>>>> = const { RefCell::new(None) };
    static OUTPUTS: RefCell<Option<Rc<Vec<Dev>>>> = const { RefCell::new(None) };
}

/// Sessions and devices are read once and shared by all the rows of a pass; this drops them, as something may have changed.
pub fn forget() {
    drop((SESSIONS.take(), OUTPUTS.take()));
}

/// The playback devices, see `forget`.
pub fn outputs() -> Rc<Vec<Dev>> {
    if let Some(v) = OUTPUTS.with_borrow(Clone::clone) {
        return v;
    }
    let v = Rc::new(devices(false)); // outside the borrow: COM can run the window procedure
    OUTPUTS.set(Some(v.clone()));
    v
}

fn all_sessions() -> Rc<Vec<(bool, IAudioSessionControl2)>> {
    if let Some(v) = SESSIONS.with_borrow(Clone::clone) {
        return v;
    }
    let v = Rc::new(render_sessions(default_device(false)));
    SESSIONS.set(Some(v.clone()));
    v
}

/// (name, image path) of a process: ("chrome", "C:\\…\\chrome.exe").
fn proc_info(pid: u32) -> Option<(String, String)> {
    let path = winrust_common::proc::exe_path(pid)?;
    let name = path.rsplit('\\').next().unwrap_or(&path).trim_end_matches(".exe").to_string();
    Some((name, path))
}

/// The apps with an audio session: (pid, name, image path), one entry per process, by name.
/// The path is None for system sounds (pid 0) and when the process cannot be opened.
pub fn apps() -> Vec<(u32, String, Option<String>)> {
    let mut out: Vec<(u32, String, Option<String>)> = vec![];
    for &(on_default, ref s) in all_sessions().iter() {
        let pid = unsafe { s.GetProcessId() }.unwrap_or(0);
        let system = unsafe { s.IsSystemSoundsSession() }.0 == 0; // S_OK: it is the system sounds session
        if system && !on_default {
            continue;
        }
        let pid = if system { 0 } else { pid };
        if out.iter().any(|o| o.0 == pid) {
            continue;
        }
        let (name, path) = if pid == 0 {
            (t!("Системные звуки", "System sounds", ar: "أصوات النظام", ja: "システム サウンド", pt: "Sons do sistema", zh: "系统声音", es: "Sonidos del sistema", de: "Systemklänge", fr: "Sons système", tr: "Sistem sesleri", tw: "系統音效", uk: "Системні звуки", pl: "Dźwięki systemowe").to_string(), None)
        } else {
            match proc_info(pid) {
                Some((name, path)) => (name, Some(path)),
                None => (format!("PID {pid}"), None),
            }
        };
        out.push((pid, name, path));
    }
    out.sort_by_key(|a| a.1.to_lowercase());
    out
}

fn app_volumes(pid: u32) -> Vec<ISimpleAudioVolume> {
    filter_app_volumes(&all_sessions(), &[pid])
}

// ---- volume and mute ----

/// 0.0..=1.0; None when there is no such device (or app).
pub fn volume(src: Src) -> Option<f32> {
    unsafe {
        match src {
            Src::Out | Src::Mic => endpoint(src == Src::Mic)?.GetMasterVolumeLevelScalar().ok(),
            Src::App(pid) => app_volumes(pid).first()?.GetMasterVolume().ok(),
        }
    }
}

pub fn set_volume(src: Src, v: f32) {
    let v = v.clamp(0.0, 1.0);
    unsafe {
        match src {
            Src::Out | Src::Mic => {
                if let Some(e) = endpoint(src == Src::Mic) {
                    let _ = e.SetMasterVolumeLevelScalar(v, null());
                }
            }
            Src::App(pid) => app_volumes(pid).iter().for_each(|a| drop(a.SetMasterVolume(v, null()))),
        }
    }
}

pub fn muted(mic: bool) -> Option<bool> {
    unsafe { Some(endpoint(mic)?.GetMute().ok()?.as_bool()) }
}

pub fn set_mute(mic: bool, m: bool) {
    if let Some(e) = endpoint(mic) {
        let _ = unsafe { e.SetMute(m, null()) };
    }
}
