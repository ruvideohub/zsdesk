//! Work-in-progress: bounded, SFW-only Wallhaven search. Does not apply images.
//! All network calls are blocking and must run off the UI thread.
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wallpaper {
    id: String,
    pub category: String,
    pub width: u32,
    pub height: u32,
    extension: &'static str,
}
impl Wallpaper {
    pub fn id(&self) -> &str { &self.id }
    pub fn extension(&self) -> &'static str { self.extension }
    /// Build links from the validated identifier instead of trusting URLs in a response.
    pub fn image_url(&self) -> String {
        format!("https://w.wallhaven.cc/full/{}/wallhaven-{}.{}", &self.id[..2], self.id, self.extension)
    }
    pub fn thumbnail_url(&self) -> String {
        format!("https://th.wallhaven.cc/small/{}/{}.jpg", &self.id[..2], self.id)
    }
    pub fn source_url(&self) -> String { format!("https://wallhaven.cc/w/{}", self.id) }
}

#[derive(Clone, Copy, Debug)]
pub enum Category { All, General, Anime, People }
impl Category {
    fn bits(self) -> &'static str {
        match self { Self::All => "111", Self::General => "100", Self::Anime => "010", Self::People => "001" }
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Order { Recent, Random }

fn search_url(query: &str, category: Category, order: Order, page: u32) -> Result<String, &'static str> {
    // Never allow a query to change our SFW filter or introduce extra parameters.
    if query.chars().count() > 256 || query.chars().any(char::is_control) { return Err("Invalid search"); }
    if !(1..=1000).contains(&page) { return Err("Invalid page"); }
    let sorting = match order { Order::Recent => "date_added", Order::Random => "random" };
    Ok(format!("https://wallhaven.cc/api/v1/search?purity=100&categories={}&sorting={}&page={}&q={}", category.bits(), sorting, page, crate::http::encode(query)))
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
    Some(Wallpaper {id:id.into(),category:category.into(),width,height,extension})
}

/// Reject malformed responses and cap processed results even if a server sends too many.
fn parse_response(v: &Value) -> Result<Vec<Wallpaper>, &'static str> {
    let array=v["data"].as_array().ok_or("Unexpected response")?;
    Ok(array.iter().take(24).filter_map(parse_entry).collect())
}

/// Fetch a single page (up to 24), without an account or API key. No image is downloaded.
pub fn search(query: &str, category: Category, order: Order, page: u32) -> Result<Vec<Wallpaper>, String> {
    let url=search_url(query,category,order,page).map_err(str::to_owned)?;
    let response=crate::http::get(&url,&[])?;
    if response.status == 429 {return Err("Wallhaven rate limit; try again later".into());}
    if !response.ok() {return Err(format!("Wallhaven returned HTTP {}",response.status));}
    let json=response.json().ok_or("Unexpected response")?;
    parse_response(&json).map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn entry() -> Value {json!({"id":"94x38z","purity":"sfw","category":"anime","file_type":"image/jpeg","dimension_x":1920,"dimension_y":1080,"path":"https://malicious.invalid/"})}
    #[test] fn only_validated_fields_make_canonical_links() {
        let w=parse_entry(&entry()).unwrap();
        assert_eq!(w.image_url(),"https://w.wallhaven.cc/full/94/wallhaven-94x38z.jpg");
        assert_eq!(w.thumbnail_url(),"https://th.wallhaven.cc/small/94/94x38z.jpg");
        assert_eq!(w.source_url(),"https://wallhaven.cc/w/94x38z");
    }
    #[test] fn rejects_nsfw_bad_ids_and_bad_dimensions() {
        for (key,value) in [("id",json!("../bad")),("purity",json!("nsfw")),("file_type",json!("image/svg+xml")),("dimension_x",json!(0)),("dimension_y",json!(999999)),("category",json!("unknown"))] {
            let mut e=entry(); e[key]=value; assert!(parse_entry(&e).is_none(),"{key}");
        }
    }
    #[test] fn bounded_response_and_fixed_filter() {
        assert_eq!(parse_response(&json!({"data":vec![entry(); 30]})).unwrap().len(),24);
        let url=search_url("cats&purity=111",Category::General,Order::Random,1).unwrap();
        assert!(url.contains("purity=100&categories=100"));
        assert!(url.contains("cats%26purity%3D111"));
        assert!(search_url("x\nheader",Category::All,Order::Recent,1).is_err());
        assert!(search_url("",Category::All,Order::Recent,0).is_err());
    }
}
