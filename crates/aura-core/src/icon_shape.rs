//! Shared, renderer-independent geometry and rasterization for adaptive icons.
//! This policy does not modify the original icon files, hit boxes, or layouts.

/// Existing profiles keep their original icons until a user selects a shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconShape { #[default] Original, Square, Rounded, Circle }

use std::sync::atomic::{AtomicU8,Ordering};
static CURRENT: AtomicU8 = AtomicU8::new(0);
impl IconShape {
    pub fn as_str(self) -> &'static str { match self {Self::Original=>"original",Self::Square=>"square",Self::Rounded=>"rounded",Self::Circle=>"circle"} }
    pub fn parse(s: &str) -> Option<Self> { match s {"original"=>Some(Self::Original),"square"=>Some(Self::Square),"rounded"=>Some(Self::Rounded),"circle"=>Some(Self::Circle),_=>None} }
    fn code(self) -> u8 { match self {Self::Original=>0,Self::Square=>1,Self::Rounded=>2,Self::Circle=>3} }
}
pub fn current() -> IconShape { match CURRENT.load(Ordering::Acquire) {1=>IconShape::Square,2=>IconShape::Rounded,3=>IconShape::Circle,_=>IconShape::Original} }
pub fn set_current(shape: IconShape) { CURRENT.store(shape.code(),Ordering::Release); }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconPlate {
    /// Square plate, in caller coordinates.
    pub x: f32, pub y: f32, pub size: f32, pub radius: f32,
    /// The shaped icon occupies the full slot; pixels are clipped to the mask.
    pub icon_x: f32, pub icon_y: f32, pub icon_size: f32,
}

/// Shape geometry for the common icon slot. The image covers the slot and is
/// clipped to this shape rather than being inset inside it.
/// Callers must preserve the unmodified/native path when `None` is returned.
pub fn plate(shape: IconShape, x: f32, y: f32, slot: f32) -> Option<IconPlate> {
    if shape == IconShape::Original || !x.is_finite() || !y.is_finite() || !slot.is_finite() || slot <= 0.0 { return None; }
    let radius = match shape {
        IconShape::Original => return None,
        IconShape::Square => 0.0,
        IconShape::Rounded => slot*0.22,
        IconShape::Circle => slot*0.5,
    };
    Some(IconPlate {x,y,size:slot,radius,icon_x:x,icon_y:y,icon_size:slot})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn original_and_bad_inputs_never_change_existing_icons() {
        assert_eq!(plate(IconShape::Original,0.0,0.0,64.0),None);
        for size in [0.0,-1.0,f32::NAN,f32::INFINITY] {assert_eq!(plate(IconShape::Circle,0.0,0.0,size),None);}
        assert_eq!(plate(IconShape::Square,f32::NAN,0.0,64.0),None);
    }
    #[test] fn shapes_keep_the_original_icon_within_plate() {
        for shape in [IconShape::Square,IconShape::Rounded,IconShape::Circle] {
            for size in [16.0,32.0,64.0,128.0] {
                let p=plate(shape,10.0,20.0,size).unwrap();
                assert!(p.icon_x>=p.x && p.icon_y>=p.y);
                assert!(p.icon_x+p.icon_size<=p.x+p.size && p.icon_y+p.icon_size<=p.y+p.size);
                assert!(p.radius>=0.0 && p.radius<=p.size/2.0);
                assert_eq!(p.icon_size,p.size);
                assert_eq!(p.icon_x,p.x); assert_eq!(p.icon_y,p.y);
            }
        }
    }
    #[test] fn size_scales_without_distorting_the_original_bitmap() {
        let a=plate(IconShape::Rounded,0.0,0.0,64.0).unwrap();
        let b=plate(IconShape::Rounded,0.0,0.0,128.0).unwrap();
        assert_eq!(a.icon_size*2.0,b.icon_size); assert_eq!(a.radius*2.0,b.radius);
    }
}

/// A BGRA premultiplied, square adaptive icon. Input is never mutated.
/// Transparent margins are removed; the visible content is scaled to the
/// shape with slight centered bleed and composited over an opaque colour.
/// The mask edge itself is antialiased and therefore partially transparent.
pub fn adaptive_bgra(width:u32,height:u32,src:&[u8],shape:IconShape,bg:[u8;3],size:u32)->Option<Vec<u8>> {
    if shape==IconShape::Original || width==0 || height==0 || width>2048 || height>2048 || !(8..=512).contains(&size) {return None;}
    if src.len()!=width as usize*height as usize*4 {return None;}
    let (mut left,mut top,mut right,mut bottom)=(width,height,0,0);let mut count=0u32;
    for y in 0..height {for x in 0..width {
        if src[((y*width+x)*4+3) as usize]>=16 {left=left.min(x);top=top.min(y);right=right.max(x);bottom=bottom.max(y);count+=1;}
    }}
    if count<4{return None;}
    let w=(right-left+1) as f32;let h=(bottom-top+1) as f32;
    // Preserve the whole long side of narrow artwork, with only 4% bleed.
    // Empty sides are filled by the opaque background, not stretched pixels.
    let side=w.max(h)/1.04;let cx=(left as f32+right as f32+1.0)*0.5;let cy=(top as f32+bottom as f32+1.0)*0.5;
    let radius=match shape{IconShape::Square=>0.0,IconShape::Rounded=>size as f32*0.22,IconShape::Circle=>size as f32*0.5,IconShape::Original=>return None};
    let mut out=vec![0u8;size as usize*size as usize*4];
    for y in 0..size {for x in 0..size {
        let dist=|px:f32,py:f32| {
            let qx=(px-radius).max(0.0).min((size as f32-2.0*radius).max(0.0));
            let qy=(py-radius).max(0.0).min((size as f32-2.0*radius).max(0.0));
            let dx=px-(qx+radius);let dy=py-(qy+radius);(dx*dx+dy*dy).sqrt()
        };
        let d=dist(x as f32+0.5,y as f32+0.5);
        let inside=if radius==0.0 || d<=radius-0.71 {16} else if d>=radius+0.71 {0} else {
            let mut n=0;for sy in 0..4 {for sx in 0..4 {
                if dist(x as f32+(sx as f32+0.5)/4.0,y as f32+(sy as f32+0.5)/4.0)<=radius {n+=1;}
            }}n
        };
        if inside==0{continue;}
        let rx=cx-side/2.0+(x as f32+0.5)*side/size as f32-0.5;
        let ry=cy-side/2.0+(y as f32+0.5)*side/size as f32-0.5;
        let outside=rx < left as f32-0.5 || rx > right as f32+0.5 || ry < top as f32-0.5 || ry > bottom as f32+0.5;
        let fx=rx.clamp(left as f32,right as f32);let fy=ry.clamp(top as f32,bottom as f32);
        let x0=fx.floor() as u32;let y0=fy.floor() as u32;let x1=(x0+1).min(width-1);let y1=(y0+1).min(height-1);
        let tx=fx-x0 as f32;let ty=fy-y0 as f32;
        let sample=|c:usize|->f32 {if outside{return 0.0;}let get=|xx:u32,yy:u32|src[((yy*width+xx)*4) as usize+c] as f32;
            (get(x0,y0)*(1.0-tx)+get(x1,y0)*tx)*(1.0-ty)+(get(x0,y1)*(1.0-tx)+get(x1,y1)*tx)*ty};
        let a=sample(3).clamp(0.0,255.0)/255.0;let coverage=inside as f32/16.0;
        let at=((y*size+x)*4) as usize;
        for c in 0..3 {out[at+c]=((sample(c)+bg[c] as f32*(1.0-a))*coverage).round().clamp(0.0,255.0) as u8;}
        out[at+3]=(255.0*coverage).round() as u8;
    }}
    Some(out)
}

#[cfg(test)] mod adaptive_tests {
    use super::*;
    #[test] fn mask_is_opaque_inside_and_transparent_outside() {
        let src=vec![255;16*16*4];
        for shape in [IconShape::Square,IconShape::Rounded,IconShape::Circle] {
            let p=adaptive_bgra(16,16,&src,shape,[10,20,30],32).unwrap();
            assert_eq!(p[(16*32+16)*4+3],255);
            if shape==IconShape::Square{assert_eq!(p[3],255)}else{assert_eq!(p[3],0)}
        }
    }
    #[test] fn opaque_background_and_premultiplied_edges() {
        let mut src=vec![0;16*16*4];for y in 6..10 {for x in 6..10 {let i=(y*16+x)*4;src[i+2]=128;src[i+3]=128;}}
        let p=adaptive_bgra(16,16,&src,IconShape::Circle,[30,40,50],32).unwrap();
        let mid=(16*32+16)*4;assert_eq!(p[mid+3],255);assert!(p[mid+2]>128);
        for px in p.chunks_exact(4){assert!(px[0]<=px[3]&&px[1]<=px[3]&&px[2]<=px[3]);}
    }
    #[test] fn narrow_artwork_is_not_severely_center_cropped() {
        let mut src=vec![0;16*16*4];
        for y in 2..14 {for x in 6..10 {let i=(y*16+x)*4;src[i+1]=255;src[i+3]=255;}}
        let p=adaptive_bgra(16,16,&src,IconShape::Square,[10,20,30],32).unwrap();
        assert_eq!(p[(2*32+16)*4+1],255);assert_eq!(p[(29*32+16)*4+1],255);
        assert_eq!(p[(16*32+1)*4],10); // background rather than an extruded edge
        assert_eq!(p[(16*32+1)*4+3],255);
    }
    #[test] fn removes_transparent_padding_and_handles_bad_data() {
        let mut src=vec![0;16*16*4];for y in 5..11 {for x in 5..11 {let i=(y*16+x)*4;src[i]=255;src[i+3]=255;}}
        let p=adaptive_bgra(16,16,&src,IconShape::Square,[0,0,0],32).unwrap();assert_eq!(p[0],255);assert_eq!(p[3],255);
        assert!(adaptive_bgra(16,16,&src,IconShape::Original,[0,0,0],32).is_none());
        assert!(adaptive_bgra(16,16,&[],IconShape::Circle,[0,0,0],32).is_none());
    }
}
