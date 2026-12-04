//! Bounded, SFW-only Wallhaven search and file download.
//! All network calls are blocking and must run off the UI thread.
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Wallpaper {
    id: String,
    pub category: String,
    pub width: u32,
    pub height: u32,
    extension: String,
    pub views: u64,
    pub favorites: u64,
    pub file_size: u64,
    pub uploader: String,
    pub tags: Vec<String>,
}
impl Wallpaper {
    pub fn id(&self) -> &str { &self.id }
    pub fn extension(&self) -> &str { &self.extension }
    /// Build links from the validated identifier instead of trusting URLs in a response.
    pub fn image_url(&self) -> String {
        format!("https://w.wallhaven.cc/full/{}/wallhaven-{}.{}", &self.id[..2], self.id, self.extension)
    }
    pub fn thumbnail_url(&self) -> String {
        format!("https://th.wallhaven.cc/lg/{}/{}.jpg", &self.id[..2], self.id)
    }
    pub fn source_url(&self) -> String { format!("https://wallhaven.cc/w/{}", self.id) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category { All, General, Anime, People }
impl Category {
    fn bits(self) -> &'static str {
        match self { Self::All => "111", Self::General => "100", Self::Anime => "010", Self::People => "001" }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order { Recent, Random, Views, Favorites }

/// Preset resolution filters offered by the gallery sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution { R1920x1080, R2560x1440, R3840x2160 }
impl Resolution {
    fn bits(self) -> &'static str { match self { Self::R1920x1080=>"1920x1080", Self::R2560x1440=>"2560x1440", Self::R3840x2160=>"3840x2160" } }
}
/// Preset aspect-ratio filters offered by the gallery sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ratio { R16x9, R21x9, R16x10 }
impl Ratio {
    fn bits(self) -> &'static str { match self { Self::R16x9=>"16x9", Self::R21x9=>"21x9", Self::R16x10=>"16x10" } }
}

fn search_url(query: &str, category: Category, order: Order, page: u32, resolution: Option<Resolution>, ratio: Option<Ratio>) -> Result<String, &'static str> {
    // Never allow a query to change our SFW filter or introduce extra parameters.
    if query.chars().count() > 256 || query.chars().any(char::is_control) { return Err("Invalid search"); }
    if !(1..=1000).contains(&page) { return Err("Invalid page"); }
    let sorting = match order { Order::Recent => "date_added", Order::Random => "random", Order::Views => "views", Order::Favorites => "favorites" };
    let mut url = format!("https://wallhaven.cc/api/v1/search?purity=100&categories={}&sorting={}&page={}&q={}", category.bits(), sorting, page, crate::http::encode(query));
    if let Some(r) = resolution { url.push_str("&resolutions="); url.push_str(r.bits()); }
    if let Some(r) = ratio { url.push_str("&ratios="); url.push_str(r.bits()); }
    Ok(url)
}

fn parse_entry(v: &Value) -> Option<Wallpaper> {
    let id = v["id"].as_str()?;
    if id.len()!=6 || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {return None;}
    if v["purity"].as_str()? != "sfw" {return None;}
    let category = match v["category"].as_str()? { "general"=>"general", "anime"=>"anime", "people"=>"people", _=>return None };
    let extension = match v["file_type"].as_str()? { "image/jpeg" => "jpg", "image/png" => "png", _=>return None };
    let width=u32::try_from(v["dimension_x"].as_u64()?).ok()?;
    let height=u32::try_from(v["dimension_y"].as_u64()?).ok()?;
    if width==0 || height==0 || width>32768 || height>32768 { return None; }
    // Display metadata is optional: absent or malformed values degrade to zeros
    // rather than dropping the wallpaper. Every string is bounded.
    let views=v["views"].as_u64().unwrap_or(0).min(1_000_000_000);
    let favorites=v["favorites"].as_u64().unwrap_or(0).min(1_000_000_000);
    let file_size=v["file_size"].as_u64().unwrap_or(0).min(1<<40);
    let uploader=v["uploader"]["username"].as_str().unwrap_or("")
        .chars().filter(|c|!c.is_control()).take(40).collect();
    let tags=v["tags"].as_array().map(|list|list.iter()
        .filter_map(|t|t["name"].as_str())
        .map(|t|t.chars().filter(|c|!c.is_control()).take(24).collect::<String>())
        .filter(|t|!t.is_empty())
        .take(8).collect()).unwrap_or_default();
    Some(Wallpaper {id:id.into(),category:category.into(),width,height,extension:extension.to_string(),views,favorites,file_size,uploader,tags})
}

/// Reject malformed responses and cap processed results even if a server sends too many.
fn parse_response(v: &Value) -> Result<Vec<Wallpaper>, &'static str> {
    let array=v["data"].as_array().ok_or("Unexpected response")?;
    Ok(array.iter().take(24).filter_map(parse_entry).collect())
}

/// Fetch a single page (up to 24), without an account or API key. No image is downloaded.
pub fn search(query: &str, category: Category, order: Order, page: u32, resolution: Option<Resolution>, ratio: Option<Ratio>) -> Result<Vec<Wallpaper>, String> {
    let url=search_url(query,category,order,page,resolution,ratio).map_err(str::to_owned)?;
    let response=crate::http::get_no_redirect(&url,&[])?;
    if response.status == 429 {return Err("Wallhaven rate limit; try again later".into());}
    if !response.ok() {return Err(format!("Wallhaven returned HTTP {}",response.status));}
    let json=response.json().ok_or("Unexpected response")?;
    parse_response(&json).map_err(str::to_owned)
}

/// Download only the validated, fixed-host gallery thumbnail, with a 2 MiB
/// streaming cap and redirects disabled. No thumbnail is persisted to disk.
pub fn thumbnail(item: &Wallpaper) -> Result<Vec<u8>, String> {
    let response = crate::http::get_no_redirect_limited(&item.thumbnail_url(), 2 * 1024 * 1024)?;
    if !response.ok() { return Err(format!("Thumbnail HTTP {}", response.status)); }
    if !valid_image_signature(&response.body, "jpg") { return Err("Invalid thumbnail".into()); }
    Ok(response.body)
}

fn valid_image_signature(bytes: &[u8], extension: &str) -> bool {
    if bytes.len() < 1024 { return false; }
    match extension {
        "jpg" => bytes.starts_with(&[0xff,0xd8,0xff]),
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        _ => false,
    }
}

/// Store only into the dedicated cache folder. No existing file is ever overwritten.
fn save_image(dir: &std::path::Path, item: &Wallpaper, body: &[u8]) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64,Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    if !valid_image_signature(body,&item.extension) {return Err("Not a valid image download".into());}
    std::fs::create_dir_all(dir).map_err(|_| "Cannot create wallpaper folder")?;
    let final_path=dir.join(format!("wallhaven-{}.{}",item.id,item.extension));
    if final_path.exists() {
        // Never replace or remove anything at an existing path, even corrupt files.
        let metadata=std::fs::metadata(&final_path).map_err(|_| "Cannot inspect cached wallpaper")?;
        if !metadata.is_file() || metadata.len()>16*1024*1024 { return Err("Existing wallpaper cache is invalid".into()); }
        use std::io::Read;
        let file=std::fs::File::open(&final_path).map_err(|_| "Cannot read cached wallpaper")?;
        let mut data=Vec::new();
        file.take(16*1024*1024+1).read_to_end(&mut data).map_err(|_| "Cannot read cached wallpaper")?;
        return if data.len() <= 16*1024*1024 && valid_image_signature(&data,&item.extension) {Ok(final_path)} else {Err("Existing wallpaper cache is invalid".into())};
    }
    let temp=dir.join(format!(".wallhaven-{}-{}-{}.part",item.id,std::process::id(),SERIAL.fetch_add(1,Ordering::Relaxed)));
    // Only delete the temporary path after we have successfully created it.
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|_| "Cannot create temporary wallpaper")?;
    let result=(|| -> Result<(),String> {
        file.write_all(body).and_then(|_| file.sync_all()).map_err(|_| "Cannot save wallpaper")?;
        drop(file);
        // Hard-link publishes atomically, and fails rather than overwriting an existing path.
        std::fs::hard_link(&temp,&final_path).map_err(|_| "Cannot publish wallpaper file")?;
        Ok(())
    })();
    let _=std::fs::remove_file(&temp);
    result?; Ok(final_path)
}

/// Download a selected result. Call on a worker thread. Existing backgrounds are untouched;
/// the caller must explicitly apply the returned path. Redirects are rejected.
pub fn download(item: &Wallpaper) -> Result<std::path::PathBuf,String> {
    let response=crate::http::get_no_redirect(&item.image_url(),&[])?;
    if !response.ok() { return Err(format!("Wallhaven image returned HTTP {}",response.status)); }
    let base=std::env::var_os("LOCALAPPDATA").ok_or("No local application folder")?;
    save_image(&std::path::PathBuf::from(base).join("AuraUI").join("Wallhaven"),item,&response.body)
}

/// Download the original image into `dest` in Range chunks, reporting bytes received so far.
/// An existing non-empty `dest` is reused. Call on a worker thread.
pub fn fetch_original(
    item: &Wallpaper,
    dest: &std::path::Path,
    on_progress: &mut dyn FnMut(u64),
) -> Result<std::path::PathBuf, String> {
    if let Ok(meta) = std::fs::metadata(dest) {
        if meta.is_file() && meta.len() > 0 {
            on_progress(meta.len());
            return Ok(dest.to_path_buf());
        }
    }
    let url = item.image_url();
    const CHUNK: u64 = 4 * 1024 * 1024;
    let mut body: Vec<u8> = Vec::new();
    let mut offset = 0u64;
    loop {
        let range = format!("bytes={offset}-{}", offset + CHUNK - 1);
        let response = crate::http::get_no_redirect(&url, &[("Range", range.as_str())])?;
        match response.status {
            206 | 200 => {
                let n = response.body.len() as u64;
                body.extend_from_slice(&response.body);
                offset += n;
                on_progress(offset);
                if response.status == 200 || n < CHUNK || n == 0 {
                    break;
                }
                if item.file_size > 0 && offset >= item.file_size {
                    break;
                }
            }
            416 => break,
            status => return Err(format!("Wallhaven image returned HTTP {status}")),
        }
        if body.len() > 64 * 1024 * 1024 {
            return Err("Image is too large".into());
        }
    }
    if !valid_image_signature(&body, &item.extension) {
        return Err("Not a valid image download".into());
    }
    let parent = dest.parent().ok_or("Cannot resolve cache folder")?;
    std::fs::create_dir_all(parent).map_err(|_| "Cannot create cache folder")?;
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = parent.join(format!(".{name}.part"));
    std::fs::write(&tmp, &body).map_err(|_| "Cannot write cache file")?;
    if let Err(error) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Cannot publish cache file: {error}"));
    }
    Ok(dest.to_path_buf())
}

/// Publish an already-downloaded original from the cache into the Wallhaven folder.
/// Call on a worker thread. Never overwrites a valid existing file.
pub fn import_cached(item: &Wallpaper, cache: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let body = std::fs::read(cache).map_err(|_| "Cannot read cached wallpaper")?;
    let base = std::env::var_os("LOCALAPPDATA").ok_or("No local application folder")?;
    save_image(&std::path::PathBuf::from(base).join("AuraUI").join("Wallhaven"), item, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn entry() -> Value {json!({"id":"94x38z","purity":"sfw","category":"anime","file_type":"image/jpeg","dimension_x":1920,"dimension_y":1080,"path":"https://malicious.invalid/"})}
    #[test] fn only_validated_fields_make_canonical_links() {
        let w=parse_entry(&entry()).unwrap();
        assert_eq!(w.image_url(),"https://w.wallhaven.cc/full/94/wallhaven-94x38z.jpg");
        assert_eq!(w.thumbnail_url(),"https://th.wallhaven.cc/lg/94/94x38z.jpg");
        assert_eq!(w.source_url(),"https://wallhaven.cc/w/94x38z");
    }
    #[test] fn rejects_nsfw_bad_ids_and_bad_dimensions() {
        for (key,value) in [("id",json!("../bad")),("purity",json!("nsfw")),("file_type",json!("image/svg+xml")),("dimension_x",json!(0)),("dimension_y",json!(999999)),("category",json!("unknown"))] {
            let mut e=entry(); e[key]=value; assert!(parse_entry(&e).is_none(),"{key}");
        }
    }
    #[test] fn storage_refuses_overwrite_and_bad_content() {
        let w=parse_entry(&entry()).unwrap();
        let dir=std::env::temp_dir().join(format!("wallhaven-test-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&dir);
        assert!(save_image(&dir,&w,&vec![0;1024]).is_err());
        let mut image=vec![0;1500]; image[..3].copy_from_slice(&[0xff,0xd8,0xff]);
        let path=save_image(&dir,&w,&image).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(),image);
        std::fs::write(&path,b"user data").unwrap();
        assert!(save_image(&dir,&w,&image).is_err());
        assert_eq!(std::fs::read(&path).unwrap(),b"user data");
        let _=std::fs::remove_dir_all(&dir);
    }
    #[test] fn bounded_response_and_fixed_filter() {
        assert_eq!(parse_response(&json!({"data":vec![entry(); 30]})).unwrap().len(),24);
        let url=search_url("cats&purity=111",Category::General,Order::Random,1,None,None).unwrap();
        assert!(url.contains("purity=100&categories=100"));
        assert!(url.contains("cats%26purity%3D111"));
        assert!(search_url("x\nheader",Category::All,Order::Recent,1,None,None).is_err());
        assert!(search_url("",Category::All,Order::Recent,0,None,None).is_err());
        let url=search_url("",Category::All,Order::Views,1,Some(Resolution::R1920x1080),Some(Ratio::R16x9)).unwrap();
        assert!(url.contains("sorting=views")&&url.contains("resolutions=1920x1080")&&url.contains("ratios=16x9"));
    }
    #[test] fn optional_metadata_degrades_without_dropping() {
        let w=parse_entry(&entry()).unwrap();
        assert_eq!((w.views,w.favorites,w.file_size,w.uploader.len(),w.tags.len()),(0,0,0,0,0));
        let mut rich=entry();
        rich["views"]=json!(12400); rich["favorites"]=json!(31);
        rich["file_size"]=json!(5347737);
        rich["uploader"]=json!({"username":"LandscapeLover"});
        rich["tags"]=json!([{"name":"Mountain"},{"name":"Sunset"},{"name":"bad\ntag"}]);
        let w=parse_entry(&rich).unwrap();
        assert_eq!(w.views,12400);
        assert_eq!(w.uploader,"LandscapeLover");
        assert_eq!(w.tags,vec!["Mountain","Sunset","badtag"]);
    }
}
