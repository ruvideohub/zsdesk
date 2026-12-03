//! Shared, renderer-independent geometry for optional uniform app icon plates.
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
    /// The original icon fits here without stretching or clipping.
    pub icon_x: f32, pub icon_y: f32, pub icon_size: f32,
}

/// A plate for the common icon slot. A circular plate's inset keeps the square
/// image entirely inside the circle even when the input has opaque corners.
/// Callers must preserve the unmodified/native path when `None` is returned.
pub fn plate(shape: IconShape, x: f32, y: f32, slot: f32) -> Option<IconPlate> {
    if shape == IconShape::Original || !x.is_finite() || !y.is_finite() || !slot.is_finite() || slot <= 0.0 { return None; }
    let (radius, content) = match shape {
        IconShape::Original => return None,
        IconShape::Square => (0.0,0.84),
        IconShape::Rounded => (slot*0.22,0.78),
        IconShape::Circle => (slot*0.5,0.68),
    };
    let icon_size=slot*content;
    let inset=(slot-icon_size)*0.5;
    Some(IconPlate {x,y,size:slot,radius,icon_x:x+inset,icon_y:y+inset,icon_size})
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
                if shape==IconShape::Circle {
                    // Distance of the icon's corner from the plate centre.
                    assert!(p.icon_size*std::f32::consts::SQRT_2/2.0 < p.size/2.0);
                }
            }
        }
    }
    #[test] fn size_scales_without_distorting_the_original_bitmap() {
        let a=plate(IconShape::Rounded,0.0,0.0,64.0).unwrap();
        let b=plate(IconShape::Rounded,0.0,0.0,128.0).unwrap();
        assert_eq!(a.icon_size*2.0,b.icon_size); assert_eq!(a.radius*2.0,b.radius);
    }
}
