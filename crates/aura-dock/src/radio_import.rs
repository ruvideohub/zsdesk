//! Import a user-selected UTF-8 M3U station catalogue off the UI thread.
//! Import never modifies the source file and only replaces the saved copy after validation.
use std::io::Read;
use std::path::Path;
use crate::radio_playlist::{self, Station};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OPENFILENAMEW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR};

pub enum Choice { Cancelled, Failed, Loaded(Vec<Station>) }

pub fn path() -> std::path::PathBuf { crate::radio_store::playlist(&crate::config::dir()) }

fn read_bounded(path: &Path) -> Option<(Vec<u8>, Vec<Station>)> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take((radio_playlist::MAX_PLAYLIST_BYTES + 1) as u64).read_to_end(&mut bytes).ok()?;
    let stations = radio_playlist::parse_user(&bytes).ok()?;
    if stations.is_empty() { return None; }
    Some((bytes, stations))
}

pub fn load_saved() -> Option<Vec<Station>> { crate::radio_store::load_custom(&crate::config::dir()).ok() }

/// A common file dialog on a worker's STA avoids nesting the Dock's RefCell message loop.
pub fn choose() -> Choice {
    let filter: Vec<u16> = "M3U playlists\0*.m3u;*.m3u8\0All files\0*.*\0\0".encode_utf16().collect();
    let title: Vec<u16> = "Select station playlist (UTF-8 M3U)\0".encode_utf16().collect();
    let mut filename = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrFile: PWSTR(filename.as_mut_ptr()),
        nMaxFile: filename.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() { return Choice::Cancelled; }
    let end = filename.iter().position(|&c| c == 0).unwrap_or(filename.len());
    use std::os::windows::ffi::OsStringExt;
    let selected = std::path::PathBuf::from(std::ffi::OsString::from_wide(&filename[..end]));
    let Some((bytes, _)) = read_bounded(&selected) else { return Choice::Failed };
    match crate::radio_store::import(&crate::config::dir(), &bytes) {
        Ok(stations) => Choice::Loaded(stations),
        Err(_) => Choice::Failed,
    }
}
