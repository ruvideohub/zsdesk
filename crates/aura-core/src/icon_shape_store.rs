//! Optional shared icon appearance, independent of either product's profile.
//! The only writer action is an explicit user selection. Unknown JSON fields
//! survive saves; invalid existing settings are not replaced.
use std::{io,path::{Path,PathBuf}};
use serde_json::{Map,Value};
use crate::icon_shape::IconShape;

pub fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("AuraUI").join("icon-appearance.json"))
}
fn object(path:&Path)->io::Result<Map<String,Value>> {
    match crate::profile_file::load_existing::<Value>(path)? {
        None=>Ok(Map::new()),
        Some(Value::Object(map))=>Ok(map),
        _=>Err(io::Error::new(io::ErrorKind::InvalidData,"icon appearance must be a JSON object")),
    }
}
pub fn load_at(path:&Path)->io::Result<IconShape> {
    let obj=object(path)?;
    match obj.get("shape") {
        None=>Ok(IconShape::Original),
        Some(Value::String(s))=>IconShape::parse(s).ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"unknown icon shape")),
        _=>Err(io::Error::new(io::ErrorKind::InvalidData,"invalid icon shape")),
    }
}
pub fn save_at(path:&Path,shape:IconShape)->io::Result<()> {
    // Do not replace a value introduced by a newer version or corrupt input.
    let _ = load_at(path)?;
    let mut obj=object(path)?;
    obj.insert("shape".into(),Value::String(shape.as_str().into()));
    crate::profile_file::save(path,&Value::Object(obj))
}
pub fn load()->io::Result<IconShape> {
    load_at(&path().ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"APPDATA unavailable"))?)
}
pub fn save(shape:IconShape)->io::Result<()> {
    save_at(&path().ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"APPDATA unavailable"))?,shape)
}

#[cfg(test)] mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64,Ordering};
    static N:AtomicU64=AtomicU64::new(0);
    fn path()->PathBuf {std::env::temp_dir().join(format!("aura-icon-style-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed))).join("style.json")}
    #[test] fn missing_defaults_and_all_styles_roundtrip() {
        let p=path();assert_eq!(load_at(&p).unwrap(),IconShape::Original);
        for shape in [IconShape::Original,IconShape::Square,IconShape::Rounded,IconShape::Circle] {save_at(&p,shape).unwrap();assert_eq!(load_at(&p).unwrap(),shape);}
        let _=std::fs::remove_dir_all(p.parent().unwrap());
    }
    #[test] fn unknown_fields_survive_and_invalid_file_is_never_overwritten() {
        let p=path();std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p,b"{\"future\":{\"value\":42},\"shape\":\"circle\"}").unwrap();
        save_at(&p,IconShape::Rounded).unwrap();
        let v:Value=serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();assert_eq!(v["future"]["value"],42);
        std::fs::write(&p,b"{invalid").unwrap();assert!(save_at(&p,IconShape::Square).is_err());assert_eq!(std::fs::read(&p).unwrap(),b"{invalid");
        let _=std::fs::remove_dir_all(p.parent().unwrap());
    }
    #[test] fn unknown_shape_is_not_silently_applied() {
        let p=path();std::fs::create_dir_all(p.parent().unwrap()).unwrap();std::fs::write(&p,b"{\"shape\":\"future-shape\"}").unwrap();
        assert!(load_at(&p).is_err());assert!(save_at(&p,IconShape::Square).is_err());
        assert_eq!(std::fs::read(&p).unwrap(),b"{\"shape\":\"future-shape\"}");
        let _=std::fs::remove_dir_all(p.parent().unwrap());
    }
}
