//! Common visual language for desktop cards: the same live glass and hairline as Launchpad.
use crate::gfx::{Gfx, TextStyle};
use crate::ui::{self, theme, v2, v3};
use windows::core::{Interface, Result};
use windows::UI::Composition::{CompositionBrush, Compositor, ContainerVisual};

use std::sync::atomic::{AtomicU32, Ordering};
static TINT: AtomicU32 = AtomicU32::new(0.24_f32.to_bits());
static RADIUS: AtomicU32 = AtomicU32::new(18.0_f32.to_bits());
static BLUR: AtomicU32 = AtomicU32::new(0.0_f32.to_bits());
static CARD_SHADOW: AtomicU32 = AtomicU32::new(0.35_f32.to_bits());
pub fn configure(cfg: &crate::config::Config) {
    TINT.store(cfg.glass_tint.clamp(0.0, 0.9).to_bits(), Ordering::Relaxed);
    RADIUS.store(cfg.corner_radius.clamp(0.0, 64.0).to_bits(), Ordering::Relaxed);
    BLUR.store(cfg.extra_blur.max(0.0).to_bits(), Ordering::Relaxed);
    CARD_SHADOW.store(cfg.card_shadow.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

pub fn backdrop(c: &Compositor, dpi: f32) -> Option<CompositionBrush> {
    c.CreateHostBackdropBrush()
        .ok()
        .and_then(|brush| brush.cast::<CompositionBrush>().ok())
        .map(|brush| {
            let blur = f32::from_bits(BLUR.load(Ordering::Relaxed));
            if blur > 0.5 { crate::effects::blurred_backdrop(c, &brush, blur * dpi / 2.0).unwrap_or(brush) } else { brush }
        })
}

/// The background has a deliberately opaque fallback if host backdrop is unavailable.
pub fn surface(
    c: &Compositor,
    gfx: &Gfx,
    root: &ContainerVisual,
    backdrop: Option<&CompositionBrush>,
    w: f32,
    h: f32,
    k: f32,
) -> Result<()> {
    let gutter = crate::desktop_card_policy::shadow_gutter(w, h, k);
    let (w, h) = ((w - 2.0*gutter).max(1.0), (h - 2.0*gutter).max(1.0));
    let radius = (f32::from_bits(RADIUS.load(Ordering::Relaxed)) * k).min(w.min(h) / 2.0);
    let strength = f32::from_bits(CARD_SHADOW.load(Ordering::Relaxed));
    if strength > 0.0 && !theme::high_contrast() {
        // The window remains the same size, so the shadow is allocated inside a
        // fixed transparent gutter instead of being clipped at the HWND boundary.
        let blur = (gutter * 0.70).max(1.0);
        let dy = gutter * 0.15;
        let (surface, insets) = gfx.hollow_shadow_surface(radius, blur, strength, dy)?;
        let brush = c.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(windows::UI::Composition::CompositionStretch::Fill)?;
        let nine = c.CreateNineGridBrush()?;
        nine.SetSource(&brush)?;
        nine.SetInsets(insets)?;
        let shadow = c.CreateSpriteVisual()?;
        shadow.SetBrush(&nine)?;
        shadow.SetSize(v2(w + 2.0*blur, h + 2.0*blur))?;
        shadow.SetOffset(v3(gutter-blur, gutter-blur+dy, 0.0))?;
        root.Children()?.InsertAtTop(&shadow)?;
    }
    let body_root = c.CreateContainerVisual()?;
    body_root.SetOffset(v3(gutter,gutter,0.0))?;
    root.Children()?.InsertAtTop(&body_root)?;
    let root = &body_root;
    let environment = crate::desktop_card_policy::Environment {
        light: theme::light(),
        high_contrast: theme::high_contrast(),
        transparency: theme::transparency(),
        system_colors: [0; 3],
    };
    let glass = if environment.glass(backdrop.is_some()) {
        backdrop.and_then(|b| {
            let tint = f32::from_bits(TINT.load(Ordering::Relaxed));
            let [r, g, b_color] = if theme::light() { aura_core::desktop_style::SURFACE_LIGHT } else { aura_core::desktop_style::SURFACE_DARK };
            let alpha = tint.clamp(0.0, 0.9);
            ui::glass(c, b, ui::rgba(r, g, b_color, alpha), radius).ok()
        })
    } else {
        None
    };
    if let Some((body, geometry)) = glass {
        body.SetSize(v2(w, h))?;
        geometry.SetSize(v2(w, h))?;
        root.Children()?.InsertAtTop(&body)?;
    } else {
        let (body, _, _) = ui::rounded(c, w, h, radius, theme::surface(1.0))?;
        root.Children()?.InsertAtTop(&body)?;
    }
    let (rim, _, shape) = ui::rounded(c, w - k, h - k, radius, ui::rgba(0, 0, 0, 0.0))?;
    rim.SetOffset(v3(k / 2.0, k / 2.0, 0.0))?;
    shape.SetStrokeBrush(&c.CreateColorBrushWithColor(theme::ink(if theme::high_contrast() { 0.20 } else { 0.14 }))?)?;
    shape.SetStrokeThickness(k.max(1.0))?;
    root.Children()?.InsertAtTop(&rim)?;
    // A short top highlight adds depth without extending beyond the rounded
    // surface or changing the card's click and placement geometry.
    if !theme::high_contrast() && w > radius * 2.0 {
        rect(
            c,
            root,
            radius,
            1.0 * k,
            w - radius * 2.0,
            k.max(1.0),
            0.0,
            theme::ink(0.08),
        )?;
    }
    Ok(())
}

pub fn rect(
    c: &Compositor,
    root: &ContainerVisual,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: windows::UI::Color,
) -> Result<()> {
    let (v, _, _) = ui::rounded(c, w, h, r, color)?;
    v.SetOffset(v3(x, y, 0.0))?;
    root.Children()?.InsertAtTop(&v)?;
    Ok(())
}

/// Secondary labels need extra legibility against real wallpaper, while high
/// contrast continues using the operating system's own text colour.
pub fn secondary_text() -> (f32, f32, f32, f32) {
    let (r, g, b, a) = theme::text_2();
    (r, g, b, if theme::high_contrast() { a } else { a.max(0.78) })
}

/// Centre a fitted label in the same slot used by the visual grid.
pub fn centered_text(
    c: &Compositor, gfx: &Gfx, root: &ContainerVisual, value: &str,
    x: f32, y: f32, width: f32, px: f32, weight: u32,
    color: (f32, f32, f32, f32),
) -> Result<()> {
    let st = TextStyle { px, weight, color, ..Default::default() };
    let (visual, w, _) = fitted_visual(c, gfx, value, width, &st)?;
    visual.SetOffset(v3((x + ((width - w) / 2.0).max(0.0)).round(), y.round(), 0.0))?;
    root.Children()?.InsertAtTop(&visual)?;
    Ok(())
}

/// Quiet inset panel: faint fill and rim, with an opaque system-colour outline
/// instead of a translucent tint when Windows high contrast is active.
pub fn tile(
    c: &Compositor,
    root: &ContainerVisual,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    k: f32,
) -> Result<()> {
    let (v, _, shape) = ui::rounded(c, w, h, r, theme::ink(0.065))?;
    v.SetOffset(v3(x, y, 0.0))?;
    shape.SetStrokeBrush(&c.CreateColorBrushWithColor(theme::ink(
        if theme::high_contrast() { 0.20 } else { 0.08 },
    ))?)?;
    shape.SetStrokeThickness(k.max(1.0))?;
    root.Children()?.InsertAtTop(&v)?;
    Ok(())
}

/// Draw a bounded meter. Zero or invalid readings leave the track unfilled.
pub fn meter(
    c: &Compositor,
    root: &ContainerVisual,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fill: f32,
) -> Result<()> {
    if theme::high_contrast() {
        tile(c, root, x, y, w, h, h / 2.0, 1.0)?;
    } else {
        rect(c, root, x, y, w, h, h / 2.0, theme::ink(0.11))?;
    }
    let color = if theme::high_contrast() {
        theme::ink(0.20)
    } else {
        theme::accent()
    };
    if let Some(width) = crate::desktop_card_policy::meter_width(fill, w, h) {
        rect(c, root, x, y, width, h, h / 2.0, color)?;
    }
    Ok(())
}

/// Render inside a fixed width; DirectWrite truncates instead of overlapping a neighbour.
pub fn text(
    c: &Compositor,
    gfx: &Gfx,
    root: &ContainerVisual,
    value: &str,
    x: f32,
    y: f32,
    max_w: f32,
    px: f32,
    weight: u32,
    color: (f32, f32, f32, f32),
    display: bool,
    right: bool,
) -> Result<()> {
    let (v, width, _) = ui::text(
        c,
        gfx,
        value,
        &TextStyle {
            px,
            weight,
            color,
            display,
            max_w: Some(max_w.max(1.0)),
            ..Default::default()
        },
    )?;
    v.SetOffset(v3(
        (if right {
            x + (max_w - width).max(0.0)
        } else {
            x
        }).round(),
        y.round(),
        0.0,
    ))?;
    root.Children()?.InsertAtTop(&v)?;
    Ok(())
}

/// Measure once and shrink before applying the final ellipsis-constrained width.
/// Also returns the actual visual width for adjacent elements such as AM/PM.
pub fn fitted_visual(
    c: &Compositor,
    gfx: &Gfx,
    value: &str,
    max_w: f32,
    style: &TextStyle,
) -> Result<(windows::UI::Composition::SpriteVisual, f32, f32)> {
    let mut natural_style = style.clone();
    natural_style.max_w = None;
    let (natural, width, height) = ui::text(c, gfx, value, &natural_style)?;
    if width <= max_w {
        return Ok((natural, width, height));
    }
    let mut fitted = natural_style;
    fitted.px = crate::desktop_card_policy::fitted_font_size(style.px, width, max_w);
    fitted.max_w = Some((max_w - 2.0).max(1.0));
    ui::text(c, gfx, value, &fitted)
}

/// Keep live numbers whole where possible; shrink before resorting to ellipsis.
pub fn fitted_text(
    c: &Compositor,
    gfx: &Gfx,
    root: &ContainerVisual,
    value: &str,
    x: f32,
    y: f32,
    max_w: f32,
    px: f32,
    weight: u32,
    color: (f32, f32, f32, f32),
    display: bool,
) -> Result<()> {
    let st = TextStyle { px, weight, color, display, ..Default::default() };
    let (visual, _, _) = fitted_visual(c, gfx, value, max_w, &st)?;
    visual.SetOffset(v3(x.round(), y.round(), 0.0))?;
    root.Children()?.InsertAtTop(&visual)?;
    Ok(())
}

/// Fit a live value within its slot and align it to the right, without moving
/// the adjacent label or changing the meter geometry.
pub fn fitted_text_right(
    c: &Compositor, gfx: &Gfx, root: &ContainerVisual, value: &str,
    x: f32, y: f32, max_w: f32, px: f32, weight: u32,
    color: (f32, f32, f32, f32),
) -> Result<()> {
    let style = TextStyle { px, weight, color, ..Default::default() };
    let (visual, width, _) = fitted_visual(c, gfx, value, max_w, &style)?;
    let offset = crate::desktop_card_policy::right_text_offset(max_w, width);
    visual.SetOffset(v3((x + offset).round(), y.round(), 0.0))?;
    root.Children()?.InsertAtTop(&visual)?;
    Ok(())
}

/// A compact tinted icon tile and two-line header, shared by all information cards.
pub fn header(
    c: &Compositor,
    gfx: &Gfx,
    root: &ContainerVisual,
    title: &str,
    subtitle: &str,
    glyph: &str,
    k: f32,
) -> Result<()> {
    if theme::high_contrast() {
        tile(c, root, 18.0 * k, 16.0 * k, 32.0 * k, 32.0 * k, 11.0 * k, k)?;
    } else {
        rect(
            c,
            root,
            18.0 * k,
            16.0 * k,
            32.0 * k,
            32.0 * k,
            11.0 * k,
            ui::rgba(10, 132, 255, if theme::light() { 0.11 } else { 0.18 }),
        )?;
    }
    let icon_color = if theme::high_contrast() {
        theme::text()
    } else {
        theme::accent_f()
    };
    let (icon, iw, ih) = ui::text(
        c,
        gfx,
        glyph,
        &TextStyle {
            px: 15.0 * k,
            icons: true,
            color: icon_color,
            ..Default::default()
        },
    )?;
    icon.SetOffset(v3(34.0 * k - iw / 2.0, 32.0 * k - ih / 2.0, 0.0))?;
    root.Children()?.InsertAtTop(&icon)?;
    text(
        c,
        gfx,
        root,
        title,
        60.0 * k,
        14.0 * k,
        186.0 * k,
        14.0 * k,
        600,
        theme::text(),
        false,
        false,
    )?;
    text(
        c,
        gfx,
        root,
        subtitle,
        60.0 * k,
        33.0 * k,
        186.0 * k,
        10.0 * k,
        500,
        secondary_text(),
        false,
        false,
    )?;
    Ok(())
}
