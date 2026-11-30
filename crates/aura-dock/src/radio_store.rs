//! Durable radio catalogue selection. The imported playlist is never deleted
//! when switching back to the Pervii catalogue.
use std::{fs, io::{self, Read}, path::{Path, PathBuf}, sync::Mutex};
use crate::radio_playlist::{self, Station};

static WRITER: Mutex<()> = Mutex::new(());
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source { Default, Custom }

pub fn playlist(dir: &Path) -> PathBuf { dir.join("radio-playlist.m3u") }
fn previous(dir: &Path) -> PathBuf { dir.join("radio-playlist.previous.m3u") }
fn preference(dir: &Path) -> PathBuf { dir.join("radio-source.txt") }
fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "Invalid radio playlist or source") }

/// An absent preference preserves the behaviour of pre-existing installs:
/// a saved import wins, otherwise the default catalogue is used.
pub fn source(dir: &Path) -> io::Result<Source> {
    let file = match fs::File::open(preference(dir)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(if playlist(dir).try_exists()? { Source::Custom } else { Source::Default });
        }
        Err(e) => return Err(e),
    };
    let mut bytes=Vec::new();
    file.take(33).read_to_end(&mut bytes)?;
    match bytes.as_slice() {
        b"default\n" => Ok(Source::Default),
        b"custom\n" => Ok(Source::Custom),
        _ => Err(invalid()),
    }
}

fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take((radio_playlist::MAX_PLAYLIST_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > radio_playlist::MAX_PLAYLIST_BYTES { return Err(invalid()); }
    Ok(bytes)
}
fn parse(bytes: &[u8]) -> io::Result<Vec<Station>> { radio_playlist::parse_user(bytes).map_err(|_| invalid()) }
pub fn load_custom(dir: &Path) -> io::Result<Vec<Station>> { parse(&read_bounded(&playlist(dir))?) }

fn preference_bytes(source: Source) -> &'static [u8] {
    match source { Source::Default => b"default\n", Source::Custom => b"custom\n" }
}

/// A custom source must still be readable and valid before changing the preference.
pub fn select(dir: &Path, source: Source) -> io::Result<()> {
    let _guard = WRITER.lock().map_err(|_| io::Error::other("radio storage busy"))?;
    if source == Source::Custom { load_custom(dir)?; }
    aura_core::atomic_file::write(&preference(dir), preference_bytes(source))
}

/// Validate before touching any saved data. Save a bounded copy of the old
/// playlist first; atomic sibling replacement never removes the old target on
/// a failed write. A source-selection failure leaves both copies recoverable.
pub fn import(dir: &Path, bytes: &[u8]) -> io::Result<Vec<Station>> {
    let _guard = WRITER.lock().map_err(|_| io::Error::other("radio storage busy"))?;
    import_with(dir, bytes, &aura_core::atomic_file::write)
}
fn import_with(dir: &Path, bytes: &[u8], write: &impl Fn(&Path, &[u8]) -> io::Result<()>) -> io::Result<Vec<Station>> {
    let stations = parse(bytes)?;
    let target = playlist(dir);
    match read_bounded(&target) {
        Ok(old) => write(&previous(dir), &old)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {},
        Err(e) => return Err(e),
    }
    write(&target, bytes)?;
    write(&preference(dir), preference_bytes(Source::Custom))?;
    Ok(stations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    fn fixture() -> PathBuf {
        let path=std::env::temp_dir().join(format!("aura-radio-store-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir_all(&path).unwrap(); path
    }
    const OLD: &[u8] = b"#EXTM3U\n#EXTINF:-1,Old\nhttp://old.example/audio\n";
    const NEW: &[u8] = b"#EXTM3U\n#EXTINF:-1,New\nhttps://new.example/audio\n";
    #[test] fn legacy_source_and_switching_never_delete_import() {
        let dir=fixture(); assert_eq!(source(&dir).unwrap(), Source::Default);
        fs::write(playlist(&dir),OLD).unwrap(); assert_eq!(source(&dir).unwrap(), Source::Custom);
        select(&dir,Source::Default).unwrap(); assert_eq!(source(&dir).unwrap(), Source::Default);
        assert_eq!(fs::read(playlist(&dir)).unwrap(),OLD);
        select(&dir,Source::Custom).unwrap(); assert_eq!(source(&dir).unwrap(), Source::Custom);
        assert_eq!(load_custom(&dir).unwrap()[0].name,"Old"); fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn import_validates_and_preserves_previous_copy() {
        let dir=fixture(); fs::write(playlist(&dir),OLD).unwrap();
        assert!(import(&dir,b"not a playlist").is_err()); assert_eq!(fs::read(playlist(&dir)).unwrap(),OLD);
        assert_eq!(import(&dir,NEW).unwrap()[0].name,"New");
        assert_eq!(fs::read(playlist(&dir)).unwrap(),NEW);assert_eq!(fs::read(previous(&dir)).unwrap(),OLD);
        assert_eq!(source(&dir).unwrap(),Source::Custom);fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn failed_replacement_keeps_old_and_backup() {
        let dir=fixture(); fs::write(playlist(&dir),OLD).unwrap();
        let result=import_with(&dir,NEW,&|path,bytes| if path==playlist(&dir){Err(io::Error::other("injected"))}else{aura_core::atomic_file::write(path,bytes)});
        assert!(result.is_err());assert_eq!(fs::read(playlist(&dir)).unwrap(),OLD);assert_eq!(fs::read(previous(&dir)).unwrap(),OLD);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn failed_source_commit_keeps_new_and_old_bytes() {
        let dir=fixture(); fs::write(playlist(&dir),OLD).unwrap(); select(&dir,Source::Default).unwrap();
        let result=import_with(&dir,NEW,&|path,bytes| if path==preference(&dir){Err(io::Error::other("injected"))}else{aura_core::atomic_file::write(path,bytes)});
        assert!(result.is_err());assert_eq!(source(&dir).unwrap(),Source::Default);
        assert_eq!(fs::read(playlist(&dir)).unwrap(),NEW);assert_eq!(fs::read(previous(&dir)).unwrap(),OLD);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn invalid_custom_and_invalid_preference_do_not_trigger_default() {
        let dir=fixture(); select(&dir,Source::Default).unwrap(); fs::write(playlist(&dir),b"bad").unwrap();
        assert!(select(&dir,Source::Custom).is_err());assert_eq!(source(&dir).unwrap(),Source::Default);
        fs::write(preference(&dir),b"broken").unwrap();assert!(source(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
