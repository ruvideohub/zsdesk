//! Background worker for slow system calls (app list, file search, volume, media,
//! radios, stats, weather, icon extraction). The UI thread never blocks: it sends a
//! request, and the worker posts `WM_APP_SVC` to the dock when a reply is ready.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use laminar_sys::apps::AppEntry;
use laminar_sys::files::FileHit;
use laminar_sys::media::NowPlaying;
use laminar_sys::stats::{Sampler, Stats};
use laminar_sys::weather::Weather;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_SVC: u32 = WM_APP + 10;

/// How warm night light makes the screen (0..1; 0.6 is a comfortable sunset).
pub const NIGHT_LIGHT_WARMTH: f32 = 0.6;

pub enum Media {
    PlayPause,
    Next,
    Previous,
}

pub enum Power {
    Lock,
    SignOut,
    Sleep,
    Restart,
    ShutDown,
}

pub enum Req {
    Apps(Vec<String>),
    Files(u64, String),
    Control,
    Stats,
    Weather(f32, f32),
    SetVolume(f32),
    /// Relative wheel adjustment; read the current endpoint when applied, not a stale UI value.
    AdjustVolume(i32),
    SetMuted(bool),
    /// Set the microphone level (0..1); it also unmutes when raised above zero.
    SetMicVolume(f32),
    SetAudioDevice { input: bool, id: String },
    SetWifi(bool),
    /// List visible Wi-Fi networks now, then again after a fresh scan.
    WifiList,
    /// Join a network; falls back to Windows' own network list for new networks.
    WifiConnect(String),
    SetBluetooth(bool),
    SetDark(bool),
    /// Warm the screen (a gamma ramp) or put the user's ramp back.
    NightLight(bool),
    /// Airplane mode: both radios off (or back on).
    Airplane(bool),
    /// Banners off — Windows' own "do not disturb" switch.
    Dnd(bool),
    Media(Media),
    Power(Power),
    /// Extract icons for these app ids into the icon cache folder.
    Icons(std::path::PathBuf, Vec<String>),
    /// Windows Update status (runs on its own thread: it takes several seconds).
    Update,
}

/// The Control Center's view of the system.
#[derive(Clone, Default)]
pub struct ControlState {
    pub volume: Option<f32>,
    pub muted: Option<bool>,
    /// Level of the default microphone, 0..1.
    pub mic_volume: Option<f32>,
    pub audio_outputs: Vec<laminar_sys::audio::AudioDevice>,
    pub audio_inputs: Vec<laminar_sys::audio::AudioDevice>,
    /// The most recent switch may have failed or only changed some Windows roles.
    pub audio_switch_failed: bool,
    /// Adapters Windows reports as connected: (is_wifi, name), e.g. `(false, "Ethernet")`.
    pub links: Vec<(bool, String)>,
    /// SSID of the Wi-Fi network the machine is on (readable without the Location permission).
    pub ssid: Option<String>,
    pub wifi_signal: Option<u8>,
    /// Battery percentage and charging state; absent when unavailable or not present.
    pub battery: Option<(u8, bool)>,
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub dark: bool,
    pub media: Option<NowPlaying>,
}

pub enum Reply {
    Apps(Vec<AppEntry>),
    Files(u64, String, Vec<FileHit>),
    Control(ControlState),
    AudioResult(bool),
    VolumeAdjusted(Option<f32>, Option<bool>),
    /// Visible networks, or the Windows error code (5: Location access is off).
    Wifi(Result<Vec<laminar_sys::radios::WifiNetwork>, u32>),
    Stats(Stats),
    Weather(u64, f32, f32, Option<Weather>),
    /// (app id, display name) for icons now in the cache.
    Icons(Vec<(String, String)>),
    Update(laminar_sys::update::UpdateStatus),
}

pub struct Services {
    tx: Sender<Req>,
    weather: Option<crate::latest_worker::LatestWorker<(f32, f32)>>,
    replies: Arc<Mutex<Vec<Reply>>>,
}

impl Services {
    pub fn start(notify: HWND) -> Self {
        // Windows' settings index for search: built (or read from its cache) in the background.
        laminar_sys::settings_index::warm();
        let (tx, rx) = channel::<Req>();
        let replies = Arc::new(Mutex::new(Vec::new()));
        let out = replies.clone();
        let hwnd = notify.0 as isize;
        let weather_out = replies.clone();
        let weather = crate::latest_worker::LatestWorker::start(
            "laminar-weather",
            |(lat, lon)| (lat, lon, laminar_sys::weather::fetch(lat, lon)),
            move |gen, (lat, lon, result)| {
                weather_out.lock().unwrap().push(Reply::Weather(gen, lat, lon, result));
                unsafe { let _ = PostMessageW(Some(HWND(hwnd as _)), WM_APP_SVC, WPARAM(0), LPARAM(0)); }
            },
        ).map_err(|error| eprintln!("weather worker could not start: {error}")).ok();
        std::thread::Builder::new()
            .name("laminar-services".into())
            .spawn(move || worker(rx, out, hwnd))
            .ok();
        Self { tx, weather, replies }
    }

    pub fn send(&self, r: Req) {
        match r {
            Req::Weather(lat, lon) => {
                if let Some(worker) = &self.weather {
                    if !worker.submit((lat, lon)) { eprintln!("weather worker is unavailable"); }
                }
            }
            other => { let _ = self.tx.send(other); }
        }
    }

    pub fn weather_is_current(&self, gen: u64) -> bool {
        self.weather.as_ref().map(|w| w.is_current(gen)).unwrap_or(false)
    }

    pub fn take(&self) -> Vec<Reply> {
        std::mem::take(&mut *self.replies.lock().unwrap())
    }
}

fn control_state() -> ControlState {
    let connection = laminar_sys::radios::wifi_current();
    let battery = laminar_sys::connectors::local::battery().ok().and_then(|b| {
        let percent = b.value?;
        if !percent.is_finite() || !(0.0..=100.0).contains(&percent) { return None; }
        Some((percent.round() as u8, b.extra.get("charging").map(|s| s == "true").unwrap_or(false)))
    });
    ControlState {
        volume: laminar_sys::audio::master_volume(),
        muted: laminar_sys::audio::is_muted(),
        mic_volume: laminar_sys::audio::mic_volume(),
        audio_outputs: laminar_sys::audio::output_devices(),
        audio_inputs: laminar_sys::audio::input_devices(),
        audio_switch_failed: false,
        links: laminar_sys::radios::connected_links(),
        ssid: connection.as_ref().map(|(ssid, _)| ssid.clone()),
        wifi_signal: connection.map(|(_, quality)| quality),
        battery,
        wifi: laminar_sys::radios::wifi_on(),
        bluetooth: laminar_sys::radios::bluetooth_on(),
        dark: laminar_sys::theme::apps_use_dark(),
        media: laminar_sys::media::now_playing(),
    }
}

fn worker(rx: Receiver<Req>, out: Arc<Mutex<Vec<Reply>>>, hwnd: isize) {
    laminar_sys::com_init_sta();
    let wic: Option<IWICImagingFactory> = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() };
    let mut sampler = Sampler::new();
    let post = |r: Reply| {
        out.lock().unwrap().push(r);
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as _)), WM_APP_SVC, WPARAM(0), LPARAM(0));
        }
    };
    while let Ok(first) = rx.recv() {
        // Coalesce: for searches only the newest query matters.
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        let newest_files = batch.iter().rposition(|r| matches!(r, Req::Files(..)));
        for (i, req) in batch.into_iter().enumerate() {
            match req {
                Req::Apps(pins) => post(Reply::Apps(laminar_sys::apps::installed_apps_with_icon_probe(&pins,
                    |id| wic.as_ref().and_then(|factory| crate::iconcache::icon_missing(factory, id))))),
                Req::Files(gen, q) => {
                    if Some(i) == newest_files {
                        let hits = laminar_sys::files::search_files(&q, 6);
                        post(Reply::Files(gen, q, hits));
                    }
                }
                Req::Control => post(Reply::Control(control_state())),
                Req::Stats => post(Reply::Stats(sampler.sample())),
                // Routed directly to the dedicated worker by Services::send.
                Req::Weather(..) => unreachable!("weather must not use the control queue"),
                Req::SetVolume(v) => {
                    let mut ok = laminar_sys::audio::set_master_volume(v);
                    if ok && v > 0.0 {
                        ok = laminar_sys::audio::set_muted(false);
                    }
                    // Don't enumerate networks and media on every slider movement.
                    if !ok { post(Reply::Control(control_state())); }
                }
                Req::AdjustVolume(steps) => {
                    if let Some(current) = laminar_sys::audio::master_volume() {
                        let next = (current + steps as f32 * 0.02).clamp(0.0, 1.0);
                        let _ = laminar_sys::audio::set_master_volume(next);
                    }
                    post(Reply::VolumeAdjusted(laminar_sys::audio::master_volume(), laminar_sys::audio::is_muted()));
                }
                Req::SetMuted(m) => {
                    laminar_sys::audio::set_muted(m);
                    post(Reply::Control(control_state()));
                }
                Req::SetMicVolume(v) => {
                    // The slider already shows the new level while the pointer moves, so this
                    // stays quiet: the next Control refresh reports what Windows really took.
                    laminar_sys::audio::set_mic_volume(v);
                }
                Req::SetAudioDevice { input, id } => {
                    let ok = if input { laminar_sys::audio::set_default_input(&id) } else { laminar_sys::audio::set_default_output(&id) };
                    post(Reply::AudioResult(ok));
                    post(Reply::Control(control_state()));
                }
                Req::SetWifi(on) => {
                    laminar_sys::radios::set_wifi(on);
                    post(Reply::Control(control_state()));
                }
                Req::WifiList => {
                    post(Reply::Wifi(laminar_sys::radios::wifi_networks_checked()));
                    // The fresh scan takes a few seconds to land in the OS cache. Do the wait
                    // on its own thread: sleeping here used to block every other request
                    // (the volume and microphone sliders included) for those seconds.
                    let later = out.clone();
                    std::thread::spawn(move || {
                        laminar_sys::radios::wifi_scan();
                        std::thread::sleep(std::time::Duration::from_millis(2500));
                        let list = laminar_sys::radios::wifi_networks_checked();
                        later.lock().unwrap().push(Reply::Wifi(list));
                        unsafe {
                            let _ = PostMessageW(Some(HWND(hwnd as _)), WM_APP_SVC, WPARAM(0), LPARAM(0));
                        }
                    });
                }
                Req::WifiConnect(ssid) => match laminar_sys::radios::wifi_connect(&ssid) {
                    Ok(()) => {
                        // Give Windows a moment to associate, then refresh the list and the tile.
                        for _ in 0..3 {
                            std::thread::sleep(std::time::Duration::from_millis(1500));
                            post(Reply::Wifi(laminar_sys::radios::wifi_networks_checked()));
                        }
                        post(Reply::Control(control_state()));
                    }
                    Err(e) => {
                        // New or password-protected network: Windows' own list asks for the password.
                        eprintln!("wifi connect {ssid}: {e}; opening the Windows network list");
                        crate::apps::launch("ms-availablenetworks:");
                    }
                },
                Req::SetBluetooth(on) => {
                    laminar_sys::radios::set_bluetooth(on);
                    post(Reply::Control(control_state()));
                }
                Req::SetDark(on) => {
                    laminar_sys::theme::set_dark_mode(on);
                    post(Reply::Control(control_state()));
                }
                Req::NightLight(on) => {
                    laminar_sys::night::set_night_light(on, NIGHT_LIGHT_WARMTH);
                }
                Req::Airplane(on) => {
                    laminar_sys::radios::set_wifi(!on);
                    laminar_sys::radios::set_bluetooth(!on);
                    post(Reply::Control(control_state()));
                }
                Req::Dnd(on) => {
                    laminar_sys::night::set_notifications_enabled(!on);
                }
                Req::Media(m) => {
                    match m {
                        Media::PlayPause => laminar_sys::media::play_pause(),
                        Media::Next => laminar_sys::media::next(),
                        Media::Previous => laminar_sys::media::previous(),
                    };
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    post(Reply::Control(control_state()));
                }
                Req::Power(p) => {
                    match p {
                        Power::Lock => laminar_sys::power::lock(),
                        Power::SignOut => laminar_sys::power::sign_out(),
                        Power::Sleep => laminar_sys::power::sleep(),
                        Power::Restart => laminar_sys::power::restart(),
                        Power::ShutDown => laminar_sys::power::shut_down(),
                    };
                }
                Req::Update => {
                    let out = out.clone();
                    std::thread::spawn(move || {
                        laminar_sys::com_init_sta();
                        let s = laminar_sys::update::status();
                        out.lock().unwrap().push(Reply::Update(s));
                        unsafe {
                            let _ = PostMessageW(Some(HWND(hwnd as _)), WM_APP_SVC, WPARAM(0), LPARAM(0));
                        }
                    });
                }
                Req::Icons(dir, ids) => {
                    let Some(wic) = &wic else { continue };
                    let mut done = Vec::new();
                    for (k, id) in ids.iter().enumerate() {
                        if let Some(name) = crate::iconcache::extract_to_cache(wic, &dir, id) {
                            done.push((id.clone(), name));
                        }
                        // Report progress in batches so tiles fill in as icons arrive.
                        if done.len() >= 24 || k + 1 == ids.len() {
                            post(Reply::Icons(std::mem::take(&mut done)));
                        }
                    }
                }
            }
        }
    }
}
