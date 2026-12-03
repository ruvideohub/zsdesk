//! Desktop-card resize and content geometry, independent of Win32 and DPI APIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges { pub left: bool, pub right: bool, pub top: bool, pub bottom: bool }
impl Edges { pub fn any(self) -> bool { self.left || self.right || self.top || self.bottom } }

/// Border hit zone takes precedence over card buttons and moving.
pub fn edges(x: i32, y: i32, width: i32, height: i32, border: i32) -> Edges {
    if x < 0 || y < 0 || x >= width || y >= height { return Edges::default(); }
    let b = border.max(1).min(width / 3).min(height / 3);
    Edges { left: x < b, right: x >= width - b, top: y < b, bottom: y >= height - b }
}

fn bounded(value: i32, low: i32, high: i32) -> i32 {
    // A legacy card may already exceed a small screen: never panic.
    if low > high { value.clamp(high, low) } else { value.clamp(low, high) }
}

/// The opposite edge stays anchored. Dimensions remain on the display and
/// within finite, DPI-scaled bounds even if the monitor is unusually small.
pub fn resized(mut rect: Rect, screen: Rect, e: Edges, dx: i32, dy: i32, min: (i32,i32), max: (i32,i32)) -> Rect {
    if e.left {
        rect.left = bounded(rect.left.saturating_add(dx), screen.left.max(rect.right.saturating_sub(max.0)), rect.right.saturating_sub(min.0).max(screen.left));
    } else if e.right {
        rect.right = bounded(rect.right.saturating_add(dx), rect.left.saturating_add(min.0).min(screen.right), screen.right.min(rect.left.saturating_add(max.0)).max(rect.left));
    }
    if e.top {
        rect.top = bounded(rect.top.saturating_add(dy), screen.top.max(rect.bottom.saturating_sub(max.1)), rect.bottom.saturating_sub(min.1).max(screen.top));
    } else if e.bottom {
        rect.bottom = bounded(rect.bottom.saturating_add(dy), rect.top.saturating_add(min.1).min(screen.bottom), screen.bottom.min(rect.top.saturating_add(max.1)).max(rect.top));
    }
    rect
}

/// Uniformly scale and centre the existing content: no stretched text or hitboxes.
pub fn fit(w: f32, h: f32, base_w: f32, base_h: f32, max_scale: f32) -> (f32,f32,f32) {
    let k = (w / base_w).min(h / base_h).min(max_scale).max(0.01);
    (k, ((w - base_w*k)/2.0).max(0.0), ((h - base_h*k)/2.0).max(0.0))
}

#[cfg(test)] mod tests {
    use super::*;
    const SCREEN: Rect = Rect {left:-1000,top:0,right:1000,bottom:800};
    const R: Rect = Rect {left:100,top:100,right:368,bottom:268};
    #[test] fn recognizes_edges_and_corners() {
        assert_eq!(edges(0,0,268,168,8),Edges{left:true,top:true,..Default::default()});
        assert_eq!(edges(267,70,268,168,8),Edges{right:true,..Default::default()});
        assert!(!edges(50,50,268,168,8).any());
        assert!(!edges(-1,0,268,168,8).any());
    }
    #[test] fn opposite_edges_stay_fixed_and_bounds_hold() {
        let nw=Edges{left:true,top:true,..Default::default()};
        let r=resized(R,SCREEN,nw,500,500,(200,120),(600,500));
        assert_eq!(r,Rect{left:168,top:148,right:368,bottom:268});
        let r=resized(R,SCREEN,nw,-2000,-2000,(200,120),(600,500));
        assert_eq!(r,Rect{left:-232,top:0,right:368,bottom:268});
        let se=Edges{right:true,bottom:true,..Default::default()};
        assert_eq!(resized(R,SCREEN,se,9999,9999,(200,120),(600,500)),Rect{left:100,top:100,right:700,bottom:600});
    }
    #[test] fn every_edge_stays_bounded_and_keeps_opposite_edge() {
        for e in [Edges{left:true,..Default::default()}, Edges{right:true,..Default::default()},
                  Edges{top:true,..Default::default()}, Edges{bottom:true,..Default::default()},
                  Edges{left:true,bottom:true,..Default::default()}, Edges{right:true,top:true,..Default::default()}] {
            for dx in [-2000, -30, 0, 30, 2000] { for dy in [-2000, -30, 0, 30, 2000] {
                let r = resized(R, SCREEN, e, dx, dy, (200,120), (600,500));
                assert!(r.left >= SCREEN.left && r.right <= SCREEN.right);
                assert!(r.top >= SCREEN.top && r.bottom <= SCREEN.bottom);
                assert!((200..=600).contains(&(r.right-r.left)));
                assert!((120..=500).contains(&(r.bottom-r.top)));
                if e.left { assert_eq!(r.right, R.right); } else if e.right { assert_eq!(r.left, R.left); }
                if e.top { assert_eq!(r.bottom, R.bottom); } else if e.bottom { assert_eq!(r.top, R.top); }
            }}
        }
    }
    #[test] fn smaller_than_minimum_display_does_not_panic() {
        let tiny = Rect {left:0,top:0,right:100,bottom:70};
        let initial = Rect {left:0,top:0,right:100,bottom:70};
        for e in [Edges{left:true,top:true,..Default::default()}, Edges{right:true,bottom:true,..Default::default()}] {
            let r = resized(initial,tiny,e,999,999,(200,120),(600,500));
            assert!(r.left >= tiny.left && r.right <= tiny.right && r.left <= r.right);
            assert!(r.top >= tiny.top && r.bottom <= tiny.bottom && r.top <= r.bottom);
        }
    }
    #[test] fn content_and_pointer_mapping_are_uniform_and_centred() {
        let (k,x,y)=fit(500.0,200.0,268.0,168.0,1.5);
        assert!((k-200.0/168.0).abs()<0.001);
        assert!((x*2.0+268.0*k-500.0).abs()<0.001);
        assert!(y.abs()<0.001);
        let p=(x+200.0*k,y+100.0*k);
        assert!(((p.0-x)/k-200.0).abs()<0.001);
        assert!(((p.1-y)/k-100.0).abs()<0.001);
    }
}

#[cfg(test)]
#[path = "desktop_power_policy.rs"]
mod power;
#[cfg(test)]
mod interaction_tests {
    use super::{fit, power};
    #[test]
    fn power_buttons_follow_the_scaled_visuals() {
        for (w,h,dpi) in [(268.0,168.0,1.0),(500.0,240.0,1.0),(300.0,300.0,1.0),(536.0,336.0,2.0)] {
            let (k,ox,oy)=fit(w,h,268.0,168.0,1.5*dpi);
            for (logical, action) in [(50.0,power::Action::SignOut),(130.0,power::Action::Restart),(210.0,power::Action::ShutDown)] {
                let (screen_x,screen_y)=(ox+logical*k,oy+100.0*k);
                assert_eq!(power::hit((screen_x-ox)/k,(screen_y-oy)/k),Some(action));
            }
        }
    }
}
