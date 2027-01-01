//! Renderer: draws a [`Scene`] with Direct2D and DirectWrite into a DirectComposition swap chain with WARP fallback.
//!
//! It decides nothing about the interface: every position, colour, size and string comes from the draw
//! list. What it adds on its own is what the widget model cannot draw: the placement of the scene box
//! at the fixed bottom edge, and the window's shadow, 1-DIP outline and configured corners around it.
//! All coordinates are DIPs; the device context carries the DPI.

use crate::scene::{Align, Color, Face, Kind, Look, Rect, Scene, TextMeasure, TextStyle};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, TAU};
use std::hash::{Hash, Hasher};
use std::mem::ManuallyDrop;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, SetWindowLongPtrW, ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED,
};
use windows::core::*;
use windows_numerics::{Matrix3x2, Vector2};

/// Transparent margin around the full-height content box, where the shadow is drawn. DIPs.
pub const MARGIN: f32 = 40.0;
/// Time between two frames of a layered window.
const LAYERED_FRAME: Duration = Duration::from_millis(16);
#[derive(Clone, Copy)]
pub struct Config {
    pub width: f32,
    pub height: f32,
    pub head: f32,
    pub radius: f32,
}

impl Config {
    pub const fn top(self) -> f32 {
        MARGIN + self.head
    }
}

// The shadow and outline match the prototype's CSS box-shadow.
const OUTLINE: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.18,
};
const SHADOW_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.28];
const SHADOW_OFFSET_Y: f32 = 12.0;
const SHADOW_SLICE: f32 = 64.0;
const SHADOW_SIGMA: f32 = 16.0; // a CSS blur radius is two standard deviations
const CLEAR: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

/// Grayscale text rendering parameters tuned by DPI: boosts contrast slightly on low-DPI (<=125%)
/// screens so grayscale stems stay crisp without ClearType color fringing.
fn text_rendering_params(
    dw: &IDWriteFactory5,
    monitor: Option<HMONITOR>,
    scale: f32,
) -> Result<IDWriteRenderingParams> {
    // SAFETY: DirectWrite factory calls on live interfaces.
    unsafe {
        let base = match monitor.and_then(|m| dw.CreateMonitorRenderingParams(m).ok()) {
            Some(p) => p,
            None => dw.CreateRenderingParams()?,
        };
        let gamma = base.GetGamma();
        let floor = if scale <= 1.25 { 0.85 } else { 0.5 };
        let enhanced_contrast = base.GetEnhancedContrast().max(floor);
        let params = dw.CreateCustomRenderingParams(
            gamma,
            enhanced_contrast,
            enhanced_contrast,
            0.0,
            DWRITE_PIXEL_GEOMETRY_FLAT,
            DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC,
            DWRITE_GRID_FIT_MODE_ENABLED,
        )?;
        params.cast()
    }
}

/// How far below the middle of its line box a text's baseline lies, in em: where CSS puts Microsoft
/// YaHei UI's (half of ascent 2080 minus descent 521, of 2048). Shared by every font.
const BASELINE: f32 = (2080.0 - 521.0) / 4096.0;

/// Pixel size of the window and its swap chain at `scale` pixels per DIP: the full-height content box
/// plus the margin on every side and the room above it.
pub fn window_size(config: Config, scale: f32) -> (i32, i32) {
    (
        ((config.width + 2.0 * MARGIN) * scale).ceil() as i32,
        ((config.height + config.top() + MARGIN) * scale).ceil() as i32,
    )
}

/// Pixel size of the swap chain: of a plain window the client area, which is never empty here.
fn pixel_size(hwnd: HWND, config: Config, plain: bool, scale: f32) -> (i32, i32) {
    if !plain {
        return window_size(config, scale);
    }
    let mut client = RECT::default();
    // SAFETY: read-only query on the caller's live window; a failure leaves the rect empty.
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    (client.right.max(1), client.bottom.max(1))
}

fn color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}
/// A scene `y` plus the scene box's top in the target, rounded to 1/64 DIP. The widget keeps an item
/// still on screen while the box changes height by moving its `y` the other way; the two halves carry
/// float rounding, and without this the sum (and the pixel row a text snaps to) flickers per frame.
fn place(y: f32, top: f32) -> f32 {
    ((y + top) * 64.0).round() / 64.0
}
fn rounded(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: radius,
        radiusY: radius,
    }
}
fn grow(r: D2D_RECT_F, by: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left - by,
        top: r.top - by,
        right: r.right + by,
        bottom: r.bottom + by,
    }
}

fn shadow_slices(top: f32, bottom: f32, scale: f32) -> [(f32, f32, f32, f32); 3] {
    let half = SHADOW_SLICE.min((bottom - top) / 2.0);
    let middle = SHADOW_SLICE * 2.0;
    [
        (0.0, SHADOW_SLICE + half, top - SHADOW_SLICE, top + half),
        (middle, middle + 1.0 / scale, top + half, bottom - half),
        (
            SHADOW_SLICE * 3.0 - half,
            middle * 2.0,
            bottom - half,
            bottom + SHADOW_SLICE,
        ),
    ]
}

// ---------- text ----------

/// Fonts and text shaping. Drawing and measuring share it, so both agree on every width.
/// Cloning is cheap: the fields are reference-counted COM pointers.
type FontKey = (&'static str, u16, Option<(usize, &'static str)>);

const MAX_LAYOUTS: usize = 1024;
const EVICT_LAYOUTS: usize = 256;
const TRIM_LAYOUTS: usize = 256;

#[derive(Clone)]
pub struct Fonts {
    dw: IDWriteFactory5,
    embedded: IDWriteFontCollection1,
    system: IDWriteFontCollection1,
    faces: Rc<RefCell<HashMap<FontKey, Slot>>>,
    features: IDWriteTypography,
    _loader: Rc<FontLoader>,
    layouts: Rc<RefCell<LayoutCache>>,
}

#[derive(Default)]
struct LayoutCache {
    buckets: HashMap<u64, Vec<TextLayout>>,
    count: usize,
    clock: u64,
}

impl LayoutCache {
    fn hash_key(text: &str, font: FontKey, size: f32, weight: u16, style: TextStyle) -> u64 {
        let mut h = DefaultHasher::new();
        text.hash(&mut h);
        font.0.hash(&mut h);
        font.1.hash(&mut h);
        font.2.hash(&mut h);
        size.to_bits().hash(&mut h);
        weight.hash(&mut h);
        style.spacing.to_bits().hash(&mut h);
        style.underline.hash(&mut h);
        style.strike.hash(&mut h);
        h.finish()
    }

    fn get(
        &mut self,
        hash: u64,
        text: &str,
        font: FontKey,
        size: f32,
        weight: u16,
        style: TextStyle,
    ) -> Option<(IDWriteTextLayout, f32, f32)> {
        let bucket = self.buckets.get_mut(&hash)?;
        let entry = bucket
            .iter_mut()
            .find(|c| c.text == text && c.font == font && c.size == size && c.weight == weight && c.style == style)?;
        self.clock = self.clock.wrapping_add(1);
        entry.stamp = self.clock;
        Some((entry.layout.clone(), entry.width, entry.baseline))
    }

    fn insert(&mut self, hash: u64, entry: TextLayout) {
        if self.count >= MAX_LAYOUTS {
            self.trim_to(MAX_LAYOUTS - EVICT_LAYOUTS);
        }
        self.clock = self.clock.wrapping_add(1);
        let mut entry = entry;
        entry.stamp = self.clock;
        self.buckets.entry(hash).or_default().push(entry);
        self.count += 1;
    }

    fn trim_to(&mut self, keep: usize) {
        if self.count <= keep {
            return;
        }
        let mut stamps: Vec<u64> = self.buckets.values().flat_map(|b| b.iter().map(|e| e.stamp)).collect();
        let drop_n = stamps.len().saturating_sub(keep);
        if drop_n == 0 {
            return;
        }
        let (_, nth, _) = stamps.select_nth_unstable(drop_n);
        let cutoff = *nth;
        let mut remaining = 0usize;
        self.buckets.retain(|_, bucket| {
            bucket.retain(|e| e.stamp >= cutoff);
            remaining += bucket.len();
            !bucket.is_empty()
        });
        self.count = remaining;
    }
}

struct TextLayout {
    text: String,
    font: FontKey,
    size: f32,
    weight: u16,
    style: TextStyle,
    layout: IDWriteTextLayout,
    width: f32,
    baseline: f32,
    stamp: u64,
}

thread_local! {
    /// A collection for each font file added on this UI thread, in the order they came; never released, as the thread
    /// may end after DirectWrite has.
    static ADDED: RefCell<Vec<&'static IDWriteFontCollection1>> = const { RefCell::new(Vec::new()) };
}

/// Adds the font file at `path` to what the windows of this UI thread draw with, and has them draw again. From
/// then on a [`Face`] may name its family. A face that named it before keeps what it was given then: have `Look::face`
/// name it only once this has returned `Ok`. The file stays mapped for as long as the program runs.
pub fn add_font_file(path: &Path) -> Result<()> {
    // SAFETY: DirectWrite factory calls with valid arguments; the path buffer outlives the call that reads it.
    let collection = unsafe {
        let dw: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let builder = dw.CreateFontSetBuilder()?;
        builder.AddFontFile(&dw.CreateFontFileReference(&HSTRING::from(path), None)?)?;
        dw.CreateFontCollectionFromFontSet(&builder.CreateFontSet()?)?
    };
    ADDED.with_borrow_mut(|a| a.push(Box::leak(Box::new(collection))));
    Ok(())
}

struct FontLoader(IDWriteFactory5, IDWriteInMemoryFontFileLoader);

impl Drop for FontLoader {
    fn drop(&mut self) {
        // SAFETY: the last Fonts owner releases its own registered loader.
        unsafe {
            let _ = self.0.UnregisterFontFileLoader(&self.1);
        }
    }
}

impl Fonts {
    /// Application font bytes as a private collection: nothing is installed.
    fn embedded(
        dw: &IDWriteFactory5,
        files: &'static [&'static [u8]],
    ) -> Result<(IDWriteFontCollection1, Rc<FontLoader>)> {
        // SAFETY: DirectWrite factory calls with valid arguments. The bytes are 'static, so the font
        // files may keep pointing at it for the life of the process.
        unsafe {
            let loader = dw.CreateInMemoryFontFileLoader()?;
            dw.RegisterFontFileLoader(&loader)?;
            let registered = Rc::new(FontLoader(dw.clone(), loader.clone()));
            let builder = dw.CreateFontSetBuilder()?;
            for &bytes in files {
                // Passing an owner object makes DirectWrite reference the bytes instead of copying them.
                let file = loader.CreateInMemoryFontFileReference(dw, bytes.as_ptr().cast(), bytes.len() as u32, dw)?;
                builder.AddFontFile(&file)?;
            }
            Ok((
                dw.CreateFontCollectionFromFontSet(&builder.CreateFontSet()?)?,
                registered,
            ))
        }
    }

    fn new(files: &'static [&'static [u8]]) -> Result<Fonts> {
        // SAFETY: DirectWrite factory calls with valid arguments; the arrays passed outlive each call.
        unsafe {
            let dw: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let (embedded, registered) = Fonts::embedded(&dw, files)?;
            let mut system = None;
            dw.GetSystemFontCollection(false, &mut system, false)?;
            let system = system.ok_or(Error::from(E_POINTER))?;

            let features = dw.CreateTypography()?;
            // Tabular figures for all text (the `scene::TextMeasure` contract). DirectWrite applies only the
            // listed features to a range that has a typography, so its usual defaults are listed too.
            for tag in [
                DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                DWRITE_FONT_FEATURE_TAG_KERNING,
                DWRITE_FONT_FEATURE_TAG_STANDARD_LIGATURES,
                DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_LIGATURES,
                DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES,
            ] {
                features.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: tag,
                    parameter: 1,
                })?;
            }
            Ok(Fonts {
                dw,
                embedded,
                system,
                faces: Rc::default(),
                features,
                _loader: registered,
                layouts: Rc::default(),
            })
        }
    }

    fn face(dw: &IDWriteFactory5, collection: &IDWriteFontCollection1, family: PCWSTR) -> Result<IDWriteTextFormat> {
        // SAFETY: DirectWrite calls on live interfaces; the family buffer outlives the call.
        unsafe {
            let format = dw.CreateTextFormat(
                family,
                collection,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                16.0,
                w!("zh-cn"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(format)
        }
    }

    fn key(face: Face) -> FontKey {
        (
            face.family,
            face.max_weight,
            face.fallback.map(|(matches, family)| (matches as usize, family)),
        )
    }

    /// The embedded fonts have the first say, then the added ones, then the system's.
    fn collection(&self, family: PCWSTR) -> Result<IDWriteFontCollection1> {
        let added = ADDED.with_borrow(Vec::clone);
        for collection in std::iter::once(&self.embedded).chain(added) {
            let (mut index, mut exists) = (0, BOOL(0));
            // SAFETY: Read-only lookup in a live collection with local out-parameters.
            unsafe {
                collection.FindFamilyName(family, &mut index, &mut exists)?;
            }
            if exists.as_bool() {
                return Ok(collection.clone());
            }
        }
        Ok(self.system.clone())
    }

    /// Whether `family` has a weight axis. Asked for 600 by axis value, a font with fixed weights draws its Regular
    /// where `SetFontWeight` alone takes its Bold.
    fn variable(&self, family: &str) -> bool {
        let family: Vec<u16> = family.encode_utf16().chain(Some(0)).collect();
        let family = PCWSTR(family.as_ptr());
        let ask = || -> Result<bool> {
            let collection = self.collection(family)?;
            let (mut index, mut exists) = (0, BOOL(0));
            // SAFETY: Read-only lookups in a live collection with local out-parameters.
            unsafe {
                collection.FindFamilyName(family, &mut index, &mut exists)?;
                if !exists.as_bool() {
                    return Ok(false);
                }
                let font = collection.GetFontFamily(index)?.GetFont(0)?;
                Ok(font
                    .CreateFontFace()?
                    .cast::<IDWriteFontFace5>()?
                    .HasVariations()
                    .as_bool())
            }
        };
        ask().unwrap_or(false)
    }

    /// Clamp to the application's heaviest face instead of synthesizing a heavier one.
    fn slot(&self, face: Face, weight: u16) -> Result<(Slot, u16)> {
        let key = Self::key(face);
        if let Some(slot) = self.faces.borrow().get(&key) {
            return Ok((slot.clone(), weight.min(face.max_weight)));
        }
        let family: Vec<u16> = face.family.encode_utf16().chain(Some(0)).collect();
        let format = Self::face(
            &self.dw,
            &self.collection(PCWSTR(family.as_ptr()))?,
            PCWSTR(family.as_ptr()),
        )?;
        if let Some((matches, family)) = face.fallback
            // Wine leaves the font fallback builder unimplemented; there the format keeps its
            // default mapping instead of the face's own one.
            && let Err(error) = self.add_fallback(&format, matches, family)
            && !unsupported(&error)
        {
            return Err(error);
        }
        let slot = Slot {
            format,
            variable: self.variable(face.family),
            fallback_variable: face.fallback.is_some_and(|(_, family)| self.variable(family)),
        };
        self.faces.borrow_mut().insert(key, slot.clone());
        Ok((slot, weight.min(face.max_weight)))
    }

    /// Adds the face's own mapping and the system's to the format's font fallback.
    fn add_fallback(&self, format: &IDWriteTextFormat, matches: fn(char) -> bool, family: &'static str) -> Result<()> {
        let ranges = fallback_ranges(matches);
        let family: Vec<u16> = family.encode_utf16().chain(Some(0)).collect();
        let collection = self.collection(PCWSTR(family.as_ptr()))?;
        // SAFETY: The range and family allocations outlive the synchronous DirectWrite calls.
        unsafe {
            let mut fallback = self.dw.CreateFontFallbackBuilder()?;
            fallback.AddMapping(&ranges, &[family.as_ptr()], &collection, None, None, 1.0)?;
            match self.add_system(&fallback) {
                // Wine cannot add the system's, and draws the rest of a line as boxes from the first character
                // that no font is named for: there one mapping takes them all.
                Err(error) if unsupported(&error) => {
                    let all = DWRITE_UNICODE_RANGE {
                        first: 0,
                        last: 0x10ffff,
                    };
                    let families = [family.as_ptr(), w!("Microsoft YaHei").0, w!("SimSun").0];
                    fallback = self.dw.CreateFontFallbackBuilder()?;
                    fallback.AddMapping(&[all], &families, &collection, None, None, 1.0)?;
                }
                result => result?,
            }
            format
                .cast::<IDWriteTextFormat1>()?
                .SetFontFallback(&fallback.CreateFontFallback()?)?;
        }
        Ok(())
    }

    fn add_system(&self, fallback: &IDWriteFontFallbackBuilder) -> Result<()> {
        #[cfg(test)]
        if WINE.get() {
            return Err(Error::from(E_NOTIMPL));
        }
        // SAFETY: both are live interfaces of this factory.
        unsafe { fallback.AddMappings(&self.dw.GetSystemFontFallback()?) }
    }

    /// A one-line layout, its width, and its line baseline. `None` when there is nothing to draw:
    /// empty text, or a size of zero (the widget shrinks elements to nothing that way).
    fn layout(
        &self,
        text: &str,
        font: Face,
        size: f32,
        weight: u16,
        style: TextStyle,
    ) -> Result<Option<(IDWriteTextLayout, f32, f32)>> {
        if text.is_empty() || size.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Ok(None);
        }
        let font_key = Self::key(font);
        let hash = LayoutCache::hash_key(text, font_key, size, weight, style);
        if let Some(hit) = self.layouts.borrow_mut().get(hash, text, font_key, size, weight, style) {
            return Ok(Some(hit));
        }
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let all = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: utf16.len() as u32,
        };
        // SAFETY: DirectWrite calls on live interfaces with a range inside the text.
        unsafe {
            let (slot, face_weight) = self.slot(font, weight)?;
            let layout = self.dw.CreateTextLayout(&utf16, &slot.format, 0.0, 0.0)?;
            layout.SetFontSize(size, all)?;
            layout.SetFontWeight(DWRITE_FONT_WEIGHT(face_weight.clamp(1, 999) as i32), all)?;
            if let Ok(layout4) = layout.cast::<IDWriteTextLayout4>() {
                let axes = [DWRITE_FONT_AXIS_VALUE {
                    axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                    value: f32::from(face_weight.clamp(1, 999)),
                }];
                for range in slot.variable_ranges(text, font) {
                    let _ = layout4.SetFontAxisValues(&axes, range);
                }
            }
            layout.SetTypography(&self.features, all)?;
            if style.spacing != 0.0 {
                layout
                    .cast::<IDWriteTextLayout1>()?
                    .SetCharacterSpacing(0.0, style.spacing, 0.0, all)?;
            }
            if style.underline {
                layout.SetUnderline(true, all)?;
            }
            if style.strike {
                layout.SetStrikethrough(true, all)?;
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let width = metrics.widthIncludingTrailingWhitespace;
            let (mut line, mut lines) = ([DWRITE_LINE_METRICS::default()], 0);
            let baseline = if layout.GetLineMetrics(Some(&mut line), &mut lines).is_ok() {
                line[0].baseline
            } else {
                size
            };
            self.layouts.borrow_mut().insert(
                hash,
                TextLayout {
                    text: text.to_owned(),
                    font: font_key,
                    size,
                    weight,
                    style,
                    layout: layout.clone(),
                    width,
                    baseline,
                    stamp: 0,
                },
            );
            Ok(Some((layout, width, baseline)))
        }
    }
}

impl TextMeasure for Fonts {
    fn width(&self, text: &str, font: Face, size: f32, weight: u16) -> f32 {
        // The trait has no error path: text that cannot be laid out measures as empty.
        self.layout(text, font, size, weight, TextStyle::default())
            .ok()
            .flatten()
            .map_or(0.0, |(_, width, _)| width)
    }
}

fn style_of<L: Look>(kind: &Kind<L>) -> TextStyle {
    match kind {
        Kind::Styled { style, .. } => *style,
        _ => TextStyle::default(),
    }
}

/// A face's format, and whether its own font and the one of its fallback have a weight axis.
#[derive(Clone)]
struct Slot {
    format: IDWriteTextFormat,
    variable: bool,
    fallback_variable: bool,
}

impl Slot {
    /// The parts of `text` that a font with a weight axis draws.
    fn variable_ranges(&self, text: &str, face: Face) -> Vec<DWRITE_TEXT_RANGE> {
        let mut ranges: Vec<DWRITE_TEXT_RANGE> = Vec::new();
        let mut at = 0;
        for c in text.chars() {
            let length = c.len_utf16() as u32;
            let fallback = face.fallback.is_some_and(|(matches, _)| matches(c));
            if (fallback && self.fallback_variable) || (!fallback && self.variable) {
                match ranges.last_mut() {
                    Some(last) if last.startPosition + last.length == at => last.length += length,
                    _ => ranges.push(DWRITE_TEXT_RANGE {
                        startPosition: at,
                        length,
                    }),
                }
            }
            at += length;
        }
        ranges
    }
}

fn fallback_ranges(matches: fn(char) -> bool) -> Vec<DWRITE_UNICODE_RANGE> {
    let mut ranges: Vec<DWRITE_UNICODE_RANGE> = Vec::new();
    for code in (0..=0x10ffff).filter(|&code| char::from_u32(code).is_some_and(matches)) {
        if let Some(last) = ranges.last_mut()
            && last.last + 1 == code
        {
            last.last = code;
        } else {
            ranges.push(DWRITE_UNICODE_RANGE {
                first: code,
                last: code,
            });
        }
    }
    ranges
}

// ---------- icons ----------

fn path_commands(data: &str) -> Vec<(u8, Vec<f32>)> {
    let bytes = data.as_bytes();
    let mut commands: Vec<(u8, Vec<f32>)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            commands.push((bytes[i], Vec::new()));
            i += 1;
            continue;
        }
        let start = i;
        if bytes[i] == b'-' {
            i += 1;
        }
        let mut dot = false;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || (bytes[i] == b'.' && !dot)) {
            dot |= bytes[i] == b'.';
            i += 1;
        }
        match (commands.last_mut(), data[start..i].parse()) {
            (Some(command), Ok(number)) => command.1.push(number),
            _ => i = i.max(start + 1), // a separator
        }
    }
    commands
}

/// Builds a geometry from SVG path data. Covers what the icons use: M L H V C A Z, absolute and relative.
/// An SVG arc as cubic curves of a quarter turn at most. `n`: both radii, the turn of the ellipse in degrees, whether
/// it is the larger of the two arcs, and whether it runs clockwise (SVG 1.1, F.6.5).
fn arc_curves(from: (f32, f32), to: (f32, f32), n: &[f32]) -> Vec<[(f32, f32); 3]> {
    if n[0] == 0.0 || n[1] == 0.0 || from == to {
        return vec![[from, to, to]];
    }
    let (sin, cos) = n[2].to_radians().sin_cos();
    let middle = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
    let half = (from.0 - middle.0, from.1 - middle.1);
    // the start, with the ellipse turned upright and made a circle of radius 1, seen from the middle of both ends
    let (x, y) = (
        (cos * half.0 + sin * half.1) / n[0],
        (cos * half.1 - sin * half.0) / n[1],
    );
    let grow = x.hypot(y).max(1.0); // radii too short to reach are stretched
    let (rx, ry, x, y) = (n[0] * grow, n[1] * grow, x / grow, y / grow);
    let square = x * x + y * y;
    let (large, clockwise) = (n[3] != 0.0, n[4] != 0.0);
    let away = ((1.0 - square) / square).max(0.0).sqrt() * if large == clockwise { -1.0 } else { 1.0 };
    let (cx, cy) = (away * y, -away * x);
    let start = (y - cy).atan2(x - cx);
    let mut sweep = (-y - cy).atan2(-x - cx) - start;
    if clockwise && sweep < 0.0 {
        sweep += TAU;
    } else if !clockwise && sweep > 0.0 {
        sweep -= TAU;
    }
    let count = (sweep.abs() / FRAC_PI_2 - 0.001).ceil().max(1.0);
    let step = sweep / count;
    let pull = 4.0 / 3.0 * (step / 4.0).tan();
    let place = |x: f32, y: f32| {
        let (x, y) = ((x + cx) * rx, (y + cy) * ry);
        (middle.0 + cos * x - sin * y, middle.1 + sin * x + cos * y)
    };
    (0..count as u32)
        .map(|i| {
            let (s0, c0) = (start + step * i as f32).sin_cos();
            let (s1, c1) = (start + step * (i + 1) as f32).sin_cos();
            [
                place(c0 - pull * s0, s0 + pull * c0),
                place(c1 + pull * s1, s1 - pull * c1),
                place(c1, s1),
            ]
        })
        .collect()
}

/// `curves`: arcs are drawn as curves, for a Direct2D without arcs.
fn path_geometry(d2d: &ID2D1Factory1, data: &str, curves: bool) -> Result<ID2D1PathGeometry1> {
    let point = |p: (f32, f32)| Vector2 { X: p.0, Y: p.1 };
    // SAFETY: geometry-sink calls between Open and Close, with segment structs that live across each call.
    unsafe {
        let geometry = d2d.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        let (mut at, mut start, mut open) = ((0.0, 0.0), (0.0, 0.0), false);
        for (command, numbers) in path_commands(data) {
            let relative = command.is_ascii_lowercase();
            let command = command.to_ascii_uppercase();
            if command == b'Z' {
                if open {
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    open = false;
                }
                at = start;
                continue;
            }
            let arity = match command {
                b'H' | b'V' => 1,
                b'C' => 6,
                b'A' => 7,
                _ => 2,
            };
            for (k, n) in numbers.chunks_exact(arity).enumerate() {
                let base = if relative { at } else { (0.0, 0.0) };
                let end = match command {
                    b'H' => (base.0 + n[0], at.1),
                    b'V' => (at.0, base.1 + n[0]),
                    _ => (base.0 + n[arity - 2], base.1 + n[arity - 1]),
                };
                if command == b'M' && k == 0 {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        open = false;
                    }
                    start = end;
                } else {
                    if !open {
                        sink.BeginFigure(point(at), D2D1_FIGURE_BEGIN_FILLED);
                        open = true;
                    }
                    match command {
                        b'C' => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: point((base.0 + n[0], base.1 + n[1])),
                            point2: point((base.0 + n[2], base.1 + n[3])),
                            point3: point(end),
                        }),
                        b'A' if curves => {
                            for [a, b, c] in arc_curves(at, end, n) {
                                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                                    point1: point(a),
                                    point2: point(b),
                                    point3: point(c),
                                });
                            }
                        }
                        b'A' => sink.AddArc(&D2D1_ARC_SEGMENT {
                            point: point(end),
                            size: D2D_SIZE_F {
                                width: n[0],
                                height: n[1],
                            },
                            rotationAngle: n[2],
                            sweepDirection: if n[4] != 0.0 {
                                D2D1_SWEEP_DIRECTION_CLOCKWISE
                            } else {
                                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                            },
                            arcSize: if n[3] != 0.0 {
                                D2D1_ARC_SIZE_LARGE
                            } else {
                                D2D1_ARC_SIZE_SMALL
                            },
                        }),
                        _ => sink.AddLine(point(end)),
                    }
                }
                at = end;
            }
        }
        if open {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close()?;
        Ok(geometry)
    }
}

// ---------- renderer ----------

thread_local! {
    static HARDWARE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}
#[cfg(test)]
thread_local! {
    /// Answers as Wine does, which has neither DirectComposition nor the system's mappings for a font fallback.
    static WINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Prefer hardware on this UI thread (default). Call before creating windows to restore a
/// saved preference. Existing windows switch through the device recovery path on their next draw.
/// Off-screen bitmaps always use WARP.
pub fn set_hardware_acceleration(enabled: bool) {
    HARDWARE.set(enabled);
}

/// The requested mode, even when the driver was unavailable.
pub fn hardware_acceleration() -> bool {
    HARDWARE.get()
}

fn with_driver<T>(enabled: bool, mut create: impl FnMut(D3D_DRIVER_TYPE) -> Result<T>) -> Result<T> {
    if enabled && let Ok(device) = create(D3D_DRIVER_TYPE_HARDWARE) {
        return Ok(device);
    }
    create(D3D_DRIVER_TYPE_WARP)
}

pub struct Renderer<L: Look> {
    hardware_requested: bool,
    /// How many added fonts the last frame could draw with.
    added: usize,
    config: Config,
    /// See `Renderer::plain`.
    plain: bool,
    translucent: bool,
    ui_scale: f32,
    overlay_opacity: f32,
    overlay_scale: f32,
    fonts: Fonts,
    resources: Option<DeviceResources<L>>,
    scale: f32,
    monitor: HMONITOR,
}

/// Only device-bound objects are discarded on device loss; the widget keeps its font measurer.
struct DeviceResources<L: Look> {
    hardware: bool,
    config: Config,
    plain: bool,
    /// Pixel size of the swap chain.
    size: (i32, i32),
    /// What shows the target in a window; `None` when the target is a bitmap of its own.
    screen: Option<Screen>,
    /// The window that gets that bitmap through `UpdateLayeredWindow`; `None` for a picture without a window.
    layered: Option<HWND>,
    /// When the layered window was last given one.
    shown_at: Option<Instant>,
    dc: ID2D1DeviceContext,
    /// Pixels per DIP of the target.
    scale: f32,
    target: Option<ID2D1Bitmap1>,
    d2d: ID2D1Factory1,
    brush: ID2D1SolidColorBrush,
    /// None in a plain window, which has none.
    shadow: Option<ID2D1Bitmap1>,
    dxgi: IDXGIDevice3,
    buffers: [Option<Scene<L>>; 2],
    buffer: usize,
    round_stroke: ID2D1StrokeStyle1,
    /// The outline of filled icons: SVG's default join, a miter that turns into a bevel past limit 4.
    /// Direct2D's own default limit is 10, which grows a spike where an outline doubles back.
    miter_stroke: ID2D1StrokeStyle1,
    solid_line_stroke: ID2D1StrokeStyle1,
    dash_strokes: HashMap<(u32, u32), ID2D1StrokeStyle1>,
    fonts: Fonts,
    // Built on first use: a view that never shows an icon or image never pays for it.
    icons: HashMap<L::Icon, ID2D1PathGeometry1>,
    /// Each bitmap with the pixel width it was decoded for.
    images: HashMap<L::Image, (ID2D1Bitmap1, u32)>,
    overlay_opacity: f32,
    overlay_scale: f32,
}

struct Screen {
    swap: IDXGISwapChain1,
    /// Signalled when the swap chain can take a new frame (maximum frame latency 1).
    frame_wait: FrameWait,
    /// `None` on the window swap chain fallback, where every `Present1` shows the frame by itself.
    composition: Option<Composition>,
}

/// The DirectComposition objects that keep the swap chain's visual attached to the window; the
/// underscored ones only need to stay alive, and dropping `device` detaches the visual again.
struct Composition {
    device: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Screen {
    /// `None` when only a layered window can show frames that let the desktop through.
    fn new(hwnd: HWND, dxgi: &IDXGIDevice, (width, height): (i32, i32), see_through: bool) -> Result<Option<Self>> {
        // SAFETY: swap-chain and composition setup; every pointer passed is a live local and `hwnd` is the
        // caller's live window.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width as u32,
                Height: height as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
                ..Default::default()
            };
            let (swap, composition) = match Self::composed(&factory, dxgi, hwnd, &desc) {
                Ok((swap, composition)) => (swap, Some(composition)),
                // Wine and Proton leave DirectComposition unimplemented; a window swap chain shows the
                // frame on its own there, but never lets the desktop through.
                Err(error) if error.code() == E_NOTIMPL => {
                    if see_through {
                        return Ok(None);
                    }
                    set_layered(hwnd, false); // what a swap chain draws on a layered window is not shown
                    let desc = DXGI_SWAP_CHAIN_DESC1 {
                        AlphaMode: DXGI_ALPHA_MODE_IGNORE, // all a window swap chain takes
                        ..desc
                    };
                    (factory.CreateSwapChainForHwnd(dxgi, hwnd, &desc, None, None)?, None)
                }
                // any other failure is the driver's: `with_driver` goes on to WARP
                Err(error) => return Err(error),
            };
            let swap2: IDXGISwapChain2 = swap.cast()?;
            swap2.SetMaximumFrameLatency(1)?;
            let frame_wait = FrameWait(swap2.GetFrameLatencyWaitableObject());
            if frame_wait.0.is_invalid() {
                return Err(Error::from_thread());
            }
            Ok(Some(Self {
                swap,
                frame_wait,
                composition,
            }))
        }
    }

    /// The swap chain composed onto `hwnd` through DirectComposition.
    fn composed(
        factory: &IDXGIFactory2,
        dxgi: &IDXGIDevice,
        hwnd: HWND,
        desc: &DXGI_SWAP_CHAIN_DESC1,
    ) -> Result<(IDXGISwapChain1, Composition)> {
        #[cfg(test)]
        if WINE.get() {
            return Err(Error::from(E_NOTIMPL));
        }
        // SAFETY: swap-chain and composition setup; every pointer passed is a live local and `hwnd` is the
        // caller's live window.
        unsafe {
            let swap = factory.CreateSwapChainForComposition(dxgi, desc, None)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            Ok((
                swap,
                Composition {
                    device: dcomp,
                    _target: target,
                    _visual: visual,
                },
            ))
        }
    }
}

fn set_layered(hwnd: HWND, on: bool) {
    // SAFETY: a style of the caller's live window.
    unsafe {
        let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let new = if on {
            old | WS_EX_LAYERED.0
        } else {
            old & !WS_EX_LAYERED.0
        };
        if new != old {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new as isize);
        }
    }
}

/// Hands a layered window its picture: rows of premultiplied BGRA.
fn update_layered(hwnd: HWND, (width, height, rows): &(u32, u32, Vec<u8>)) -> Result<()> {
    let size = SIZE {
        cx: *width as i32,
        cy: *height as i32,
    };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.cx,
            biHeight: -size.cy, // from the top down
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
        ..Default::default()
    };
    set_layered(hwnd, true);
    // SAFETY: the section holds as many bytes as `rows`, which `read` made for the same size; both GDI objects are
    // ours and go before this returns.
    unsafe {
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        std::ptr::copy_nonoverlapping(rows.as_ptr(), bits.cast::<u8>(), rows.len());
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bitmap.into());
        let origin = Some(&POINT::default() as *const _);
        let shown = UpdateLayeredWindow(
            hwnd,
            None,
            None,
            Some(&size),
            Some(dc),
            origin,
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        shown
    }
}

/// The bitmap frames are drawn into: the swap chain's, or without one a bitmap of its own that can be read back.
fn make_target(
    dc: &ID2D1DeviceContext,
    screen: Option<&Screen>,
    (width, height): (i32, i32),
    dpi: f32,
) -> Result<ID2D1Bitmap1> {
    let options = if screen.is_some() {
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW
    } else {
        D2D1_BITMAP_OPTIONS_NONE
    };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | options,
        ..Default::default()
    };
    // SAFETY: resource creation on the caller's live context; every pointer passed is a live local.
    unsafe {
        match screen {
            Some(screen) => {
                let surface: IDXGISurface = screen.swap.GetBuffer(0)?;
                dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))
            }
            None => {
                let size = D2D_SIZE_U {
                    width: width as u32,
                    height: height as u32,
                };
                dc.CreateBitmap(size, None, 0, &props)
            }
        }
    }
}

struct FrameWait(HANDLE);

impl Drop for FrameWait {
    fn drop(&mut self) {
        // SAFETY: DXGI transfers ownership of this waitable handle to the caller.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn device_lost(error: &Error) -> bool {
    matches!(
        error.code(),
        D2DERR_RECREATE_TARGET
            | DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_DEVICE_HUNG
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// Whether the interface answers that it is simply not implemented, as Wine does for the command
/// list and font fallback builder calls this file falls back from.
fn unsupported(error: &Error) -> bool {
    matches!(error.code(), E_NOTIMPL | DXGI_ERROR_UNSUPPORTED)
}

impl<L: Look> Renderer<L> {
    pub fn new(hwnd: HWND, config: Config) -> Result<Self> {
        Self::with(hwnd, config, false)
    }

    /// For a window whose frame the system draws: the scene fills the client area from its top-left corner and
    /// takes its size. No margin, shadow, outline or rounding. `Scene::height` is the client area's height.
    /// The device is built on the first `prepare`, so `set_translucent` before that decides how the window
    /// reaches the screen.
    pub fn plain(hwnd: HWND) -> Result<Self> {
        let config = Config {
            width: 0.0,
            height: 0.0,
            head: 0.0,
            radius: 0.0,
        };
        Self::with(hwnd, config, true)
    }

    fn with(hwnd: HWND, config: Config, plain: bool) -> Result<Self> {
        let fonts = Fonts::new(L::font_files())?;
        let (resources, scale) = if plain {
            // SAFETY: queries on the caller's live window.
            let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
            // A plain window reaches the screen as its first frame says: building its device now, before
            // `set_translucent`, would take a window swap chain on Wine that it can never leave again.
            (None, scale)
        } else {
            let resources = DeviceResources::new(hwnd, fonts.clone(), config, plain, 1.0, false)?;
            let scale = resources.scale;
            (Some(resources), scale)
        };
        // SAFETY: queries on the caller's live window.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        Ok(Self {
            hardware_requested: hardware_acceleration(),
            added: ADDED.with_borrow(Vec::len),
            config,
            plain,
            translucent: false,
            ui_scale: 1.0,
            overlay_opacity: 1.0,
            overlay_scale: 1.0,
            scale,
            fonts,
            resources,
            monitor,
        })
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn ui_scale(&self) -> f32 {
        self.ui_scale
    }

    pub fn set_ui_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.ui_scale = scale;
        }
    }

    pub fn set_overlay_fx(&mut self, opacity: f32, scale: f32) {
        self.overlay_opacity = opacity.clamp(0.0, 1.0);
        self.overlay_scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        if let Some(r) = &mut self.resources {
            r.overlay_opacity = self.overlay_opacity;
            r.overlay_scale = self.overlay_scale;
        }
    }

    pub fn measure(&self) -> Box<dyn TextMeasure> {
        Box::new(self.fonts.clone())
    }

    /// Set while the scene's ground lets the desktop through: ClearType needs an opaque one, so text turns grayscale.
    pub fn set_translucent(&mut self, translucent: bool) {
        if self.translucent != translucent {
            self.translucent = translucent;
            match &mut self.resources {
                // without DirectComposition it decides the way to the screen, which `prepare` then sets up anew
                Some(r) if r.plain && r.bare() => self.resources = None,
                Some(r) => r.set_translucent(translucent),
                None => {}
            }
        }
    }

    /// Whether the current device actually uses the GPU.
    pub fn is_hardware_accelerated(&self) -> bool {
        self.resources.as_ref().is_some_and(|r| r.hardware)
    }

    /// Whether the window shows its frames through `UpdateLayeredWindow`, and so has to keep `WS_EX_LAYERED`.
    pub fn layered(&self) -> bool {
        self.resources.as_ref().is_some_and(|r| r.layered.is_some())
    }

    /// Run before waiting for a frame: a replaced swap chain needs its own frame slot.
    /// A mode change or an added font, like device loss, returns false once so callers invalidate the presented scene.
    pub fn prepare(&mut self, hwnd: HWND, refresh_text: bool) -> Result<bool> {
        let (requested, added) = (hardware_acceleration(), ADDED.with_borrow(Vec::len));
        if self.hardware_requested != requested || self.added != added {
            (self.hardware_requested, self.added) = (requested, added);
            self.resources = None;
            return Ok(false);
        }
        let result = (|| {
            if self.resources.is_none() {
                let mut resources = DeviceResources::new(
                    hwnd,
                    self.fonts.clone(),
                    self.config,
                    self.plain,
                    self.ui_scale,
                    self.translucent,
                )?;
                resources.set_translucent(self.translucent);
                resources.overlay_opacity = self.overlay_opacity;
                resources.overlay_scale = self.overlay_scale;
                self.resources = Some(resources);
            }
            let r = self.resources.as_mut().ok_or(Error::from(E_POINTER))?;
            // SAFETY: queries and resource updates on the caller's window and our live COM objects.
            unsafe {
                let dpi = GetDpiForWindow(hwnd).max(96) as f32 * self.ui_scale;
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let (w, h) = pixel_size(hwnd, self.config, self.plain, dpi / 96.0);
                if r.scale != dpi / 96.0 || r.size != (w, h) {
                    r.dc.SetTarget(None::<&ID2D1Image>);
                    r.target = None;
                    if let Some(screen) = &r.screen {
                        screen.swap.ResizeBuffers(
                            0,
                            w as u32,
                            h as u32,
                            DXGI_FORMAT_UNKNOWN,
                            DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                        )?;
                    }
                    let target = make_target(&r.dc, r.screen.as_ref(), (w, h), dpi)?;
                    r.dc.SetTarget(&target);
                    r.target = Some(target);
                    r.dc.SetDpi(dpi, dpi);
                    r.scale = dpi / 96.0;
                    r.resized((w, h));
                    if !r.plain {
                        // See `DeviceResources::build`: no shadow where command lists are refused.
                        r.shadow = match r.make_shadow() {
                            Ok(bitmap) => Some(bitmap),
                            Err(error) if unsupported(&error) => None,
                            Err(error) => return Err(error),
                        };
                    }
                    r.buffers = [None, None];
                }
                if refresh_text || monitor != self.monitor || self.scale != r.scale {
                    r.dc.SetTextRenderingParams(&text_rendering_params(&self.fonts.dw, Some(monitor), r.scale)?);
                    r.buffers = [None, None];
                }
                self.scale = r.scale;
                self.monitor = monitor;
            }
            Ok(())
        })();
        self.check_device(result)
    }

    pub(crate) fn has_device(&self) -> bool {
        self.resources.is_some()
    }

    #[cfg(test)]
    pub(crate) fn lose_device(&mut self) {
        let _ = self.check_device(Err(Error::from(DXGI_ERROR_DEVICE_REMOVED)));
    }

    pub fn wait_frame(&self) {
        if let Some(r) = &self.resources {
            r.wait_frame();
        }
    }

    pub fn render(&mut self, scene: &Scene<L>) -> Result<bool> {
        let result = self.resources.as_mut().ok_or(Error::from(E_POINTER))?.render(scene);
        self.check_device(result)
    }

    #[cfg(test)]
    pub fn present_count(&self) -> Result<u32> {
        // SAFETY: read-only query on this test's swap chain.
        unsafe {
            self.resources
                .as_ref()
                .and_then(|r| r.screen.as_ref())
                .ok_or(Error::from(E_POINTER))?
                .swap
                .GetLastPresentCount()
        }
    }

    pub fn trim(&self) -> Result<()> {
        self.fonts.layouts.borrow_mut().trim_to(TRIM_LAYOUTS);
        if let Some(r) = &self.resources {
            // SAFETY: releases only unused allocations on our own device.
            unsafe {
                r.dc.GetDevice()?.ClearResources(0);
                r.dxgi.Trim();
            }
        }
        Ok(())
    }

    fn check_device(&mut self, result: Result<()>) -> Result<bool> {
        match result {
            Ok(()) => Ok(true),
            Err(error) if device_lost(&error) => {
                // Release the composition target before creating another one for the same HWND.
                self.resources = None;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

impl<L: Look> DeviceResources<L> {
    /// Sets up drawing for `hwnd`, which must have `WS_EX_NOREDIRECTIONBITMAP`. The scale comes from the
    /// window's DPI and the swap chain is `window_size(scale)` pixels; the caller gives the window that size.
    fn new(hwnd: HWND, fonts: Fonts, config: Config, plain: bool, ui_scale: f32, translucent: bool) -> Result<Self> {
        // SAFETY: read-only query on the caller's live window.
        let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 * ui_scale / 96.0;
        let size = pixel_size(hwnd, config, plain, scale);
        // Retry the whole device setup, including DirectComposition, not just D3D11CreateDevice.
        with_driver(hardware_acceleration(), |driver| {
            let window = Some((hwnd, driver, translucent || !plain));
            Self::build(window, fonts.clone(), config, plain, size, scale)
        })
    }

    /// `window`: what it draws for, the driver, and whether the desktop is to show through it.
    fn build(
        window: Option<(HWND, D3D_DRIVER_TYPE, bool)>,
        fonts: Fonts,
        config: Config,
        plain: bool,
        (width, height): (i32, i32),
        scale: f32,
    ) -> Result<Self> {
        // SAFETY: device setup; every pointer passed is a live local.
        unsafe {
            let dpi = scale * 96.0;
            let hwnd = window.map(|(hwnd, ..)| hwnd);
            let driver = window.map_or(D3D_DRIVER_TYPE_WARP, |(_, driver, _)| driver);
            let mut d3d = None;
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice = d3d.ok_or(Error::from(E_POINTER))?.cast()?;
            let screen = match window {
                Some((hwnd, _, see_through)) => Screen::new(hwnd, &dxgi, (width, height), see_through)?,
                None => None,
            };
            let layered = hwnd.filter(|_| screen.is_none());

            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = d2d
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let target = make_target(&dc, screen.as_ref(), (width, height), dpi)?;
            dc.SetTarget(&target);
            dc.SetDpi(dpi, dpi);

            // Grayscale antialiasing with symmetric natural rendering and DPI-tuned contrast (no ClearType fringing).
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let monitor = hwnd.map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST));
            dc.SetTextRenderingParams(&text_rendering_params(&fonts.dw, monitor, scale)?);

            let brush = dc.CreateSolidColorBrush(&CLEAR, None)?;
            let round_stroke = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    ..Default::default()
                },
                None,
            )?;
            let miter_stroke = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    lineJoin: D2D1_LINE_JOIN_MITER_OR_BEVEL,
                    miterLimit: 4.0,
                    ..Default::default()
                },
                None,
            )?;
            let solid_line_stroke = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    ..Default::default()
                },
                None,
            )?;
            let mut resources = Self {
                hardware: driver == D3D_DRIVER_TYPE_HARDWARE,
                config,
                plain,
                size: (width, height),
                screen,
                layered,
                shown_at: None,
                dc,
                scale,
                target: Some(target),
                d2d,
                brush,
                shadow: None,
                dxgi: dxgi.cast()?,
                buffers: [None, None],
                buffer: 0,
                round_stroke,
                miter_stroke,
                solid_line_stroke,
                dash_strokes: HashMap::new(),
                fonts,
                icons: HashMap::new(),
                images: HashMap::new(),
                overlay_opacity: 1.0,
                overlay_scale: 1.0,
            };
            resources.resized((width, height));
            if !plain {
                // Wine refuses EndDraw on command list targets; there the window keeps square
                // corners and no outline or shadow.
                resources.shadow = match resources.make_shadow() {
                    Ok(bitmap) => Some(bitmap),
                    Err(error) if unsupported(&error) => None,
                    Err(error) => return Err(error),
                };
            }
            Ok(resources)
        }
    }

    /// Takes over the new pixel size; a plain window's box is all of it.
    fn resized(&mut self, size: (i32, i32)) {
        self.size = size;
        if self.plain {
            self.config.width = size.0 as f32 / self.scale;
            self.config.height = size.1 as f32 / self.scale;
        }
    }

    fn set_translucent(&mut self, _translucent: bool) {
        self.buffers = [None, None];
        // SAFETY: a state change on our own context.
        unsafe {
            self.dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
    }

    /// Whether the window does without DirectComposition, as on Wine, whose Direct2D has no layers and before 11.10
    /// no arcs. Those calls return nothing to tell it by.
    fn bare(&self) -> bool {
        self.layered.is_some() || self.screen.as_ref().is_some_and(|screen| screen.composition.is_none())
    }

    /// Left edge of the scene box in the target.
    fn margin(&self) -> f32 {
        if self.plain { 0.0 } else { MARGIN }
    }

    /// Bottom edge of the scene box in the target.
    fn bottom(&self) -> f32 {
        self.config.height + if self.plain { 0.0 } else { self.config.top() }
    }

    /// Top edge of a scene box `height` tall: it stands on the bottom edge, in a plain window it hangs from the top.
    fn top(&self, height: f32) -> f32 {
        if self.plain { 0.0 } else { self.bottom() - height }
    }

    fn make_shadow(&self) -> Result<ID2D1Bitmap1> {
        // SAFETY: record and rasterize a small shadow on our own context, then restore the swap target.
        unsafe {
            let shadow = self.dc.CreateEffect(&CLSID_D2D1Shadow)?;
            shadow.SetValue(
                D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &SHADOW_SIGMA.to_le_bytes(),
            )?;
            let shadow_color: Vec<u8> = SHADOW_COLOR.iter().flat_map(|v| v.to_le_bytes()).collect();
            shadow.SetValue(
                D2D1_SHADOW_PROP_COLOR.0 as u32,
                D2D1_PROPERTY_TYPE_VECTOR4,
                &shadow_color,
            )?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.scale * 96.0,
                dpiY: self.scale * 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let bitmap = self.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: ((self.config.width + 2.0 * MARGIN) * self.scale).ceil() as u32,
                    height: (SHADOW_SLICE * 4.0 * self.scale).ceil() as u32,
                },
                None,
                0,
                &props,
            )?;
            let shape = self.dc.CreateCommandList()?;
            self.dc.SetTarget(&shape);
            self.dc.BeginDraw();
            self.brush.SetColor(&D2D1_COLOR_F { a: 1.0, ..CLEAR });
            self.dc.FillRoundedRectangle(
                &rounded(
                    D2D_RECT_F {
                        left: MARGIN,
                        top: SHADOW_SLICE,
                        right: MARGIN + self.config.width,
                        bottom: SHADOW_SLICE * 3.0,
                    },
                    self.config.radius,
                ),
                &self.brush,
            );
            if let Err(error) = self.dc.EndDraw(None, None) {
                // Wine refuses to end a command list and leaves the context on it; put the
                // window's target back so the next frame starts from a known place.
                self.dc.SetTarget(self.target.as_ref().ok_or(Error::from(E_POINTER))?);
                return Err(error);
            }
            shape.Close()?;
            shadow.SetInput(0, &shape, true);
            self.dc.SetTarget(&bitmap);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&CLEAR));
            self.dc.DrawImage(
                &shadow.GetOutput()?,
                Some(&Vector2 {
                    X: 0.0,
                    Y: SHADOW_OFFSET_Y,
                }),
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            self.dc.EndDraw(None, None)?;
            self.dc.SetTarget(self.target.as_ref().ok_or(Error::from(E_POINTER))?);
            Ok(bitmap)
        }
    }

    /// The scene frame as an opaque rounded box in a closed command list, the corner mask of a
    /// full frame; the context is left on the window's target either way.
    fn frame_shape(&self, frame: &D2D_RECT_F) -> Result<ID2D1CommandList> {
        // SAFETY: records one rounded rectangle on our own context and restores the target.
        unsafe {
            let shape = self.dc.CreateCommandList()?;
            self.dc.SetTarget(&shape);
            self.dc.BeginDraw();
            self.brush.SetColor(&D2D1_COLOR_F { a: 1.0, ..CLEAR });
            self.dc
                .FillRoundedRectangle(&rounded(*frame, self.config.radius), &self.brush);
            if let Err(error) = self.dc.EndDraw(None, None) {
                self.dc.SetTarget(self.target.as_ref().ok_or(Error::from(E_POINTER))?);
                return Err(error);
            }
            shape.Close()?;
            self.dc.SetTarget(self.target.as_ref().ok_or(Error::from(E_POINTER))?);
            Ok(shape)
        }
    }

    /// Blocks until the swap chain can take the next frame. Call once per presented frame, before
    /// sampling the clock for an animation frame, so the frame shows the time it is presented at.
    pub fn wait_frame(&self) {
        if let Some(screen) = &self.screen {
            // SAFETY: waits on the swap chain's own handle, which lives as long as `self`.
            unsafe {
                // APC completion is not a frame slot.
                WaitForSingleObjectEx(screen.frame_wait.0, 1000, false);
            }
        } else if let Some(at) = self.shown_at {
            // nothing tells when a layered window can take a frame
            std::thread::sleep(LAYERED_FRAME.saturating_sub(at.elapsed()));
        }
    }

    /// Draws one frame and presents it. The scene box is `scene.height` tall and sits on the fixed
    /// bottom edge of the full-height content area.
    pub fn render(&mut self, scene: &Scene<L>) -> Result<()> {
        let (margin, top) = (self.margin(), self.top(scene.height));
        let frame = D2D_RECT_F {
            left: margin,
            top,
            right: margin + self.config.width,
            bottom: self.bottom(),
        };
        let overlay_fx = self.overlay_opacity < 0.999 || (self.overlay_scale - 1.0).abs() > 0.0001;
        let dirty = if overlay_fx {
            self.buffers = [None, None];
            None
        } else {
            self.damage(scene)
        };
        // shortcut: an identical forced redraw uses DXGI's full-frame fallback; skip it if these become frequent.
        let mut pixel_rects: Vec<RECT> = dirty
            .as_ref()
            .map(|regions| {
                regions
                    .iter()
                    .map(|r| RECT {
                        left: (r.left * self.scale).round() as i32,
                        top: (r.top * self.scale).round() as i32,
                        right: (r.right * self.scale).round() as i32,
                        bottom: (r.bottom * self.scale).round() as i32,
                    })
                    .collect()
            })
            .unwrap_or_default();
        // SAFETY: Direct2D and DXGI calls on resources this struct owns; structs passed by pointer are
        // locals that outlive each call.
        unsafe {
            // The opaque rounded box masks the frame's corners on a full redraw; where command
            // lists are refused the window keeps square corners, like a plain one.
            let shape = if dirty.is_none() && !self.plain {
                match self.frame_shape(&frame) {
                    Ok(shape) => Some(shape),
                    Err(error) if unsupported(&error) => None,
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            self.dc.BeginDraw();
            let regions: Vec<_> = dirty
                .as_ref()
                .map_or_else(|| vec![None], |regions| regions.iter().copied().map(Some).collect());
            // Only a partial redraw culls by them.
            let bounds: Vec<_> = scene
                .items
                .iter()
                .map(|i| dirty.as_ref().and_then(|_| self.bounds(&i.kind)))
                .collect();
            for region in regions {
                if let Some(dirty) = &region {
                    self.dc.PushAxisAlignedClip(dirty, D2D1_ANTIALIAS_MODE_ALIASED);
                }
                self.dc.Clear(Some(&CLEAR));
                // The items go first, inside a plain rectangular clip: text keeps its ClearType there at no cost,
                // where a rounded clip would put the whole window through a layer.
                let scaled = (self.overlay_scale - 1.0).abs() > 0.0001;
                if scaled {
                    let s = self.overlay_scale;
                    let cx = frame.left + self.config.width / 2.0;
                    let cy = frame.top + scene.height / 2.0;
                    self.dc.SetTransform(&Matrix3x2 {
                        M11: s,
                        M22: s,
                        M31: cx * (1.0 - s),
                        M32: cy * (1.0 - s),
                        ..Default::default()
                    });
                }
                let faded = self.overlay_opacity < 0.999;
                if faded {
                    let mut layer = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: frame,
                        geometricMask: ManuallyDrop::new(None),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: self.overlay_opacity,
                        opacityBrush: ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                    };
                    self.dc.PushLayer(&layer, None);
                    ManuallyDrop::drop(&mut layer.geometricMask);
                    ManuallyDrop::drop(&mut layer.opacityBrush);
                }
                self.dc.PushAxisAlignedClip(&frame, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                let mut clips = Vec::new();
                let mut groups = Vec::new();
                for (item, bound) in scene.items.iter().zip(&bounds) {
                    if L::floats(item.id) {
                        continue;
                    }
                    if let Some(dirty) = &region
                        && !matches!(
                            item.kind,
                            Kind::PushClip { .. } | Kind::PopClip | Kind::PushGroup { .. } | Kind::PopGroup
                        )
                        && let Some(r) = bound
                        && (margin + r.right() + 2.0 <= dirty.left
                            || margin + r.x - 2.0 >= dirty.right
                            || top + r.bottom() + 2.0 <= dirty.top
                            || top + r.y - 2.0 >= dirty.bottom)
                    {
                        continue;
                    }
                    self.draw(&item.kind, scene.height, frame, &mut clips, &mut groups)?;
                }
                while let Some((prev, layer)) = groups.pop() {
                    if layer {
                        self.dc.PopLayer();
                    }
                    self.dc.SetTransform(&prev);
                }
                while let Some(layer) = clips.pop() {
                    self.pop_clip(layer); // the scene left a clip open
                }
                self.dc.PopAxisAlignedClip();
                if faded {
                    self.dc.PopLayer();
                }
                if scaled {
                    self.dc.SetTransform(&Matrix3x2::identity());
                }
                // Then the window's own shape around them: what lies outside the rounded box is erased, which
                // rounds the corners; the 1-DIP outline goes just outside the edge; the shadow goes underneath.
                if let (Some(shape), Some(shadow)) = (&shape, &self.shadow) {
                    // Use the original native mask, restricted to the corner pixels it can change.
                    for (x, y) in [
                        (frame.left, frame.top),
                        (frame.right - self.config.radius, frame.top),
                        (frame.left, frame.bottom - self.config.radius),
                        (frame.right - self.config.radius, frame.bottom - self.config.radius),
                    ] {
                        let clip = D2D_RECT_F {
                            left: ((x * self.scale).floor() - 1.0) / self.scale,
                            top: ((y * self.scale).floor() - 1.0) / self.scale,
                            right: (((x + self.config.radius) * self.scale).ceil() + 1.0) / self.scale,
                            bottom: (((y + self.config.radius) * self.scale).ceil() + 1.0) / self.scale,
                        };
                        self.dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                        self.dc.DrawImage(
                            shape,
                            None,
                            None,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            D2D1_COMPOSITE_MODE_DESTINATION_IN,
                        );
                        self.dc.PopAxisAlignedClip();
                    }
                    self.brush.SetColor(&OUTLINE);
                    self.dc.DrawRoundedRectangle(
                        &rounded(grow(frame, 0.5), self.config.radius + 0.5),
                        &self.brush,
                        1.0,
                        None,
                    );
                    // At 64 DIPs from a corner the 16-DIP blur is flat; stretch only that middle row.
                    let width = self.config.width + 2.0 * MARGIN;
                    for (source_top, source_bottom, dest_top, dest_bottom) in
                        shadow_slices(frame.top, frame.bottom, self.scale)
                    {
                        // Short views join cropped corners without a flipped or singular middle slice.
                        if dest_bottom <= dest_top {
                            continue;
                        }
                        let scale_y = (dest_bottom - dest_top) / (source_bottom - source_top);
                        self.dc.SetTransform(&Matrix3x2 {
                            M11: 1.0,
                            M22: scale_y,
                            M32: dest_top - source_top * scale_y,
                            ..Default::default()
                        });
                        self.dc.DrawImage(
                            shadow,
                            Some(&Vector2 { X: 0.0, Y: source_top }),
                            Some(&D2D_RECT_F {
                                left: 0.0,
                                top: source_top,
                                right: width,
                                bottom: source_bottom,
                            }),
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            D2D1_COMPOSITE_MODE_DESTINATION_OVER,
                        );
                    }
                    self.dc.SetTransform(&Matrix3x2::identity());
                } else if region.is_some() {
                    self.dc.PopAxisAlignedClip();
                }
                if region.is_none() && !self.plain {
                    // What floats above the window goes last, over the window's shadow. A change up there
                    // always redraws the whole frame (`damage` treats it as touching the top edge).
                    for item in &scene.items {
                        if L::floats(item.id) {
                            self.draw(&item.kind, scene.height, frame, &mut clips, &mut groups)?;
                        }
                    }
                    while let Some((prev, layer)) = groups.pop() {
                        if layer {
                            self.dc.PopLayer();
                        }
                        self.dc.SetTransform(&prev);
                    }
                }
            }
            self.dc.EndDraw(None, None)?;
            if let Some(screen) = &self.screen {
                screen
                    .swap
                    .Present1(
                        1,
                        DXGI_PRESENT(0),
                        &DXGI_PRESENT_PARAMETERS {
                            DirtyRectsCount: pixel_rects.len() as u32,
                            pDirtyRects: if pixel_rects.is_empty() {
                                std::ptr::null_mut()
                            } else {
                                pixel_rects.as_mut_ptr()
                            },
                            ..Default::default()
                        },
                    )
                    .ok()?;
            } else if let Some(hwnd) = self.layered {
                update_layered(hwnd, &self.read()?)?;
                self.shown_at = Some(Instant::now());
            }
            if !overlay_fx {
                self.buffers[self.buffer] = Some(scene.clone());
            }
            self.buffer ^= 1;
            // A window swap chain presents each frame at `Present1` already; only the composed one
            // has a commit to make.
            match &self.screen {
                Some(screen) => screen
                    .composition
                    .as_ref()
                    .map_or(Ok(()), |composition| composition.device.Commit()),
                None => Ok(()),
            }
        }
    }

    /// Repair the reused backbuffer and replace every changed pixel of the last frontbuffer.
    /// Edges, changed clips, groups and morphs retain the full draw.
    fn damage(&self, scene: &Scene<L>) -> Option<Vec<D2D_RECT_F>> {
        let previous = [self.buffers[0].as_ref()?, self.buffers[1].as_ref()?];
        // Groups transform/fade children in D2D space, where untransformed bounds culling does not apply.
        if previous
            .into_iter()
            .chain([scene])
            .flat_map(|image| &image.items)
            .any(|i| matches!(i.kind, Kind::PushGroup { .. }))
        {
            return None;
        }
        let is_struct = |i: &crate::scene::Item<L>| {
            matches!(
                i.kind,
                Kind::PushClip { .. } | Kind::PopClip | Kind::PushGroup { .. } | Kind::PopGroup
            )
        };
        for before in previous {
            if before.height != scene.height
                || !before
                    .items
                    .iter()
                    .filter(|i| is_struct(i))
                    .eq(scene.items.iter().filter(|i| is_struct(i)))
            {
                return None;
            }
        }
        let mut ids = HashSet::new();
        for before in previous {
            if before.items.iter().map(|i| i.id).eq(scene.items.iter().map(|i| i.id)) {
                // The usual frame keeps every item in its place: one pass finds what changed.
                ids.extend(
                    before
                        .items
                        .iter()
                        .zip(&scene.items)
                        .filter(|(was, now)| was != now)
                        .map(|(was, _)| was.id),
                );
            } else {
                let all: HashSet<_> = before.items.iter().chain(&scene.items).map(|i| i.id).collect();
                ids.extend(all.into_iter().filter(|&id| !before.find(id).eq(scene.find(id))));
            }
        }
        if ids.is_empty() {
            return Some(Vec::new());
        }
        if ids.len() > 64 {
            return None;
        }
        // What floats above the window lies outside the scene box the regions are cut to.
        if previous
            .into_iter()
            .chain([scene])
            .flat_map(|image| &image.items)
            .any(|i| ids.contains(&i.id) && L::floats(i.id))
        {
            return None;
        }
        // Single-pass O(N) accumulation of changed item bounds across [prev0, prev1, scene].
        let mut per_id: HashMap<L::Id, Rect> = HashMap::with_capacity(ids.len());
        for image in previous.into_iter().chain([scene]) {
            let mut clips = vec![Rect::new(0.0, 0.0, self.config.width, scene.height)];
            for item in &image.items {
                match item.kind {
                    Kind::PushClip { rect, .. } => {
                        clips.push(rect);
                        continue;
                    }
                    Kind::PopClip => {
                        clips.pop();
                        continue;
                    }
                    Kind::PushGroup { .. } | Kind::PopGroup => continue,
                    _ => {}
                }
                if !ids.contains(&item.id) {
                    continue;
                }
                let Some(mut r) = self.bounds(&item.kind) else {
                    continue;
                };
                for clip in &clips {
                    let right = r.right().min(clip.right());
                    let bottom = r.bottom().min(clip.bottom());
                    r.x = r.x.max(clip.x);
                    r.y = r.y.max(clip.y);
                    r.w = right - r.x;
                    r.h = bottom - r.y;
                }
                if r.w <= 0.0 || r.h <= 0.0 {
                    continue;
                }
                per_id
                    .entry(item.id)
                    .and_modify(|b| {
                        let right = b.right().max(r.right());
                        let bottom = b.bottom().max(r.bottom());
                        b.x = b.x.min(r.x);
                        b.y = b.y.min(r.y);
                        b.w = right - b.x;
                        b.h = bottom - b.y;
                    })
                    .or_insert(r);
            }
        }
        let (margin, top) = (self.margin(), self.top(scene.height));
        let mut regions: Vec<D2D_RECT_F> = Vec::new();
        for bounds in per_id.into_values() {
            // Include antialiasing and icon strokes, and align the clear to whole pixels.
            let mut r = D2D_RECT_F {
                left: ((margin + bounds.x - 2.0) * self.scale).floor() / self.scale,
                top: ((top + bounds.y - 2.0) * self.scale).floor() / self.scale,
                right: ((margin + bounds.right() + 2.0) * self.scale).ceil() / self.scale,
                bottom: ((top + bounds.bottom() + 2.0) * self.scale).ceil() / self.scale,
            };
            if self.plain {
                // nothing is drawn around the box: a change at its edge needs no more than the change itself
                r.left = r.left.max(0.0);
                r.top = r.top.max(0.0);
                r.right = r.right.min(self.config.width);
                r.bottom = r.bottom.min(self.config.height);
            } else if r.left <= MARGIN + self.config.radius
                || r.right >= MARGIN + self.config.width - self.config.radius
                || r.top <= top + self.config.radius
                || r.bottom >= self.bottom() - self.config.radius
            {
                return None;
            }
            let mut i = 0;
            while i < regions.len() {
                let other = regions[i];
                if r.left <= other.right && r.right >= other.left && r.top <= other.bottom && r.bottom >= other.top {
                    r.left = r.left.min(other.left);
                    r.right = r.right.max(other.right);
                    r.top = r.top.min(other.top);
                    r.bottom = r.bottom.max(other.bottom);
                    regions.swap_remove(i);
                    i = 0;
                } else {
                    i += 1;
                }
            }
            regions.push(r);
        }
        Some(regions)
    }

    fn bounds(&self, kind: &Kind<L>) -> Option<Rect> {
        Some(match kind {
            Kind::Fill { rect, .. }
            | Kind::Border { rect, .. }
            | Kind::Image { rect, .. }
            | Kind::PushClip { rect, .. } => *rect,
            // A turned icon covers the box around its turned rect.
            Kind::Icon { rect, rotation, .. } => {
                let (sin, cos) = rotation.to_radians().sin_cos();
                let (w, h) = (
                    rect.w * cos.abs() + rect.h * sin.abs(),
                    rect.w * sin.abs() + rect.h * cos.abs(),
                );
                Rect::new(rect.x + (rect.w - w) / 2.0, rect.y + (rect.h - h) / 2.0, w, h)
            }
            Kind::Text {
                text,
                x,
                y,
                align,
                font,
                size,
                weight,
                line_height,
                ..
            }
            | Kind::Styled {
                text,
                x,
                y,
                align,
                font,
                size,
                weight,
                line_height,
                ..
            } => {
                let layout = self.fonts.layout(text, L::face(*font), *size, *weight, style_of(kind));
                let width = layout.ok().flatten().map_or(0.0, |(_, width, _)| width);
                let left = match align {
                    Align::Left => *x,
                    Align::Center => x - width / 2.0,
                    Align::Right => x - width,
                };
                Rect::new(left, y - size, width, line_height + 2.0 * size)
            }
            Kind::Line { points, width, .. } => {
                let (x, y) = *points.first()?;
                let (left, top, right, bottom) = points.iter().fold((x, y, x, y), |b, p| {
                    (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1))
                });
                let half = width / 2.0;
                Rect::new(left - half, top - half, right - left + width, bottom - top + width)
            }
            Kind::PopClip | Kind::PushGroup { .. } | Kind::PopGroup => return None,
        })
    }

    /// Draws one item of a scene box `height` tall. `clips` records each open clip: true for a rounded
    /// one (a layer), false for an axis-aligned one.
    fn draw(
        &mut self,
        kind: &Kind<L>,
        height: f32,
        frame: D2D_RECT_F,
        clips: &mut Vec<bool>,
        groups: &mut Vec<(Matrix3x2, bool)>,
    ) -> Result<()> {
        let (margin, top) = (self.margin(), self.top(height));
        let rect = |r: Rect| D2D_RECT_F {
            left: margin + r.x,
            top: place(r.y, top),
            right: margin + r.right(),
            bottom: place(r.bottom(), top),
        };
        // A square fill or clip that reaches an edge of the scene box is extended past it, so the frame clip
        // antialiases that edge once. Left alone, the item's own edge thins it on the same pixel row, and
        // whatever lies beneath shows through as a hairline while the box moves by fractions of a pixel.
        let bleed = |r: Rect| {
            let mut d = rect(r);
            d.left -= if r.x <= 0.0 { 1.0 } else { 0.0 };
            d.top -= if r.y <= 0.0 { 1.0 } else { 0.0 };
            d.right += if r.right() >= self.config.width { 1.0 } else { 0.0 };
            d.bottom += if r.bottom() >= height { 1.0 } else { 0.0 };
            d
        };
        // SAFETY: Direct2D drawing calls between BeginDraw and EndDraw on the context this struct owns;
        // structs passed by pointer are locals that outlive each call.
        unsafe {
            match kind {
                Kind::Fill {
                    rect: r,
                    radius,
                    color: c,
                } => {
                    self.brush.SetColor(&color(*c));
                    if *radius > 0.0 {
                        self.dc.FillRoundedRectangle(&rounded(rect(*r), *radius), &self.brush)
                    } else {
                        self.dc.FillRectangle(&bleed(*r), &self.brush)
                    }
                }
                Kind::Border {
                    rect: r,
                    radius,
                    color: c,
                    width,
                } => {
                    // A CSS border never grows past the middle of its box; a wider stroke would spill outside it.
                    let width = width.min(r.w.min(r.h) / 2.0);
                    if width > 0.0 {
                        // A stroke is centred on its path, a CSS border lies inside the edge.
                        let inner = grow(rect(*r), -width / 2.0);
                        self.brush.SetColor(&color(*c));
                        if *radius > 0.0 {
                            self.dc.DrawRoundedRectangle(
                                &rounded(inner, (radius - width / 2.0).max(0.0)),
                                &self.brush,
                                width,
                                None,
                            )
                        } else {
                            self.dc.DrawRectangle(&inner, &self.brush, width, None)
                        }
                    }
                }
                Kind::Text {
                    text,
                    x,
                    y,
                    align,
                    font,
                    size,
                    weight,
                    line_height,
                    color: c,
                }
                | Kind::Styled {
                    text,
                    x,
                    y,
                    align,
                    font,
                    size,
                    weight,
                    line_height,
                    color: c,
                    ..
                } => {
                    let style = style_of(kind);
                    let Some((layout, width, line_baseline)) =
                        self.fonts.layout(text, L::face(*font), *size, *weight, style)?
                    else {
                        return Ok(());
                    };
                    // A second font in the line can make the layout's own line taller, so the layout is
                    // positioned by its baseline.
                    let baseline = y + line_height / 2.0 + BASELINE * size;
                    let left = match align {
                        Align::Left => *x,
                        Align::Center => x - width / 2.0,
                        Align::Right => x - width,
                    };
                    self.brush.SetColor(&color(*c));
                    self.dc.DrawTextLayout(
                        Vector2 {
                            X: margin + left,
                            Y: place(baseline - line_baseline, top),
                        },
                        &layout,
                        &self.brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
                Kind::Line {
                    points,
                    width,
                    color: c,
                    dash,
                } => {
                    if points.len() < 2 || width.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                        return Ok(());
                    }
                    let stroke = match dash.filter(|&(on, off)| on >= 0.0 && off >= 0.0 && on + off > 0.0) {
                        Some((on, off)) => {
                            let (a, b) = (on / width, off / width);
                            let key = (a.to_bits(), b.to_bits());
                            if let Some(cached) = self.dash_strokes.get(&key) {
                                cached.clone()
                            } else {
                                let created = self.d2d.CreateStrokeStyle(
                                    &D2D1_STROKE_STYLE_PROPERTIES1 {
                                        lineJoin: D2D1_LINE_JOIN_ROUND,
                                        miterLimit: 10.0,
                                        dashStyle: D2D1_DASH_STYLE_CUSTOM,
                                        ..Default::default()
                                    },
                                    Some(&[a, b]),
                                )?;
                                self.dash_strokes.insert(key, created.clone());
                                created
                            }
                        }
                        None => self.solid_line_stroke.clone(),
                    };
                    self.brush.SetColor(&color(*c));
                    if points.len() == 2 {
                        let p0 = Vector2 {
                            X: margin + points[0].0,
                            Y: place(points[0].1, top),
                        };
                        let p1 = Vector2 {
                            X: margin + points[1].0,
                            Y: place(points[1].1, top),
                        };
                        self.dc.DrawLine(p0, p1, &self.brush, *width, &*stroke);
                    } else {
                        let points: Vec<Vector2> = points
                            .iter()
                            .map(|p| Vector2 {
                                X: margin + p.0,
                                Y: place(p.1, top),
                            })
                            .collect();
                        let geometry = self.d2d.CreatePathGeometry()?;
                        let sink = geometry.Open()?;
                        sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLines(&points[1..]);
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        sink.Close()?;
                        self.dc.DrawGeometry(&geometry, &self.brush, *width, &stroke);
                    }
                }
                Kind::Image {
                    image,
                    rect: r,
                    opacity,
                } => {
                    // Decoded at the pixel size it is drawn at, so a cheap linear sample is enough. Scaling the
                    // full-size bitmap in high quality on every draw costs about 4 MB of working set under WARP.
                    let bitmap = self.image(*image, (r.w * self.scale).ceil() as u32)?;
                    self.dc.DrawBitmap(
                        &bitmap,
                        Some(&rect(*r)),
                        *opacity,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }
                Kind::Icon {
                    icon,
                    rect: r,
                    color: c,
                    rotation,
                } => {
                    let geometry = self.icon(*icon)?;
                    let style = L::icon_style(*icon);
                    let (view_w, view_h) = style.view_box;
                    let stroke = style.stroke;
                    let mut place = Matrix3x2 {
                        M11: r.w / view_w,
                        M12: 0.0,
                        M21: 0.0,
                        M22: r.h / view_h,
                        M31: margin + r.x,
                        M32: place(r.y, top),
                    };
                    // An upright icon keeps the plain matrix, and with it its exact pixels.
                    if *rotation != 0.0 {
                        let (sin, cos) = rotation.to_radians().sin_cos();
                        // The rect's centre stays put: its offset from the origin is turned back into place.
                        let (x, y) = (r.w / 2.0, r.h / 2.0);
                        place = Matrix3x2 {
                            M11: place.M11 * cos,
                            M12: place.M11 * sin,
                            M21: -place.M22 * sin,
                            M22: place.M22 * cos,
                            M31: place.M31 + x - x * cos + y * sin,
                            M32: place.M32 + y - x * sin - y * cos,
                        };
                    }
                    let mut base_tx = Matrix3x2::default();
                    self.dc.GetTransform(&mut base_tx);
                    let combined = Matrix3x2 {
                        M11: place.M11 * base_tx.M11 + place.M12 * base_tx.M21,
                        M12: place.M11 * base_tx.M12 + place.M12 * base_tx.M22,
                        M21: place.M21 * base_tx.M11 + place.M22 * base_tx.M21,
                        M22: place.M21 * base_tx.M12 + place.M22 * base_tx.M22,
                        M31: place.M31 * base_tx.M11 + place.M32 * base_tx.M21 + base_tx.M31,
                        M32: place.M31 * base_tx.M12 + place.M32 * base_tx.M22 + base_tx.M32,
                    };
                    self.brush.SetColor(&color(*c));
                    self.dc.SetTransform(&combined);
                    if style.miter {
                        if style.filled {
                            self.dc.FillGeometry(&geometry, &self.brush, None);
                        }
                        self.dc.DrawGeometry(&geometry, &self.brush, stroke, &self.miter_stroke);
                    } else {
                        if style.filled {
                            self.dc.FillGeometry(&geometry, &self.brush, None);
                        }
                        self.dc.DrawGeometry(&geometry, &self.brush, stroke, &self.round_stroke);
                    }
                    self.dc.SetTransform(&base_tx);
                }
                Kind::PushClip { rect: r, radius } => {
                    let layer = *radius > 0.0 && !self.bare(); // square corners where there are no layers
                    if layer {
                        let mask: ID2D1Geometry = self
                            .d2d
                            .CreateRoundedRectangleGeometry(&rounded(rect(*r), *radius))?
                            .into();
                        let mut parameters = D2D1_LAYER_PARAMETERS1 {
                            contentBounds: rect(*r),
                            geometricMask: ManuallyDrop::new(Some(mask)),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::identity(),
                            opacity: 1.0,
                            opacityBrush: ManuallyDrop::new(None),
                            // Starting from what is already drawn lets text over an opaque fill keep ClearType.
                            layerOptions: D2D1_LAYER_OPTIONS1_INITIALIZE_FROM_BACKGROUND,
                        };
                        self.dc.PushLayer(&parameters, None);
                        ManuallyDrop::drop(&mut parameters.geometricMask); // the context holds its own reference
                    } else {
                        self.dc
                            .PushAxisAlignedClip(&bleed(*r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    }
                    clips.push(layer);
                }
                Kind::PopClip => {
                    // A pop without a push is ignored: it must not close the frame clip.
                    if let Some(layer) = clips.pop() {
                        self.pop_clip(layer);
                    }
                }
                Kind::PushGroup {
                    dx,
                    dy,
                    scale,
                    origin,
                    opacity,
                } => {
                    let mut prev = Matrix3x2::default();
                    self.dc.GetTransform(&mut prev);
                    let scaled = (*scale - 1.0).abs() > 1e-4;
                    if *dx != 0.0 || *dy != 0.0 || scaled {
                        let s = *scale;
                        let cx = margin + origin.0;
                        let cy = top + origin.1;
                        let local = Matrix3x2 {
                            M11: s,
                            M12: 0.0,
                            M21: 0.0,
                            M22: s,
                            M31: cx * (1.0 - s) + *dx,
                            M32: cy * (1.0 - s) + *dy,
                        };
                        let combined = Matrix3x2 {
                            M11: local.M11 * prev.M11 + local.M12 * prev.M21,
                            M12: local.M11 * prev.M12 + local.M12 * prev.M22,
                            M21: local.M21 * prev.M11 + local.M22 * prev.M21,
                            M22: local.M21 * prev.M12 + local.M22 * prev.M22,
                            M31: local.M31 * prev.M11 + local.M32 * prev.M21 + prev.M31,
                            M32: local.M31 * prev.M12 + local.M32 * prev.M22 + prev.M32,
                        };
                        self.dc.SetTransform(&combined);
                    }
                    let pushed_layer = *opacity < 0.999;
                    if pushed_layer {
                        let mut layer = D2D1_LAYER_PARAMETERS1 {
                            contentBounds: frame,
                            geometricMask: ManuallyDrop::new(None),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::identity(),
                            opacity: opacity.clamp(0.0, 1.0),
                            opacityBrush: ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                        };
                        self.dc.PushLayer(&layer, None);
                        ManuallyDrop::drop(&mut layer.geometricMask);
                        ManuallyDrop::drop(&mut layer.opacityBrush);
                    }
                    groups.push((prev, pushed_layer));
                }
                Kind::PopGroup => {
                    if let Some((prev, layer)) = groups.pop() {
                        if layer {
                            self.dc.PopLayer();
                        }
                        self.dc.SetTransform(&prev);
                    }
                }
            }
        }
        Ok(())
    }

    fn pop_clip(&self, layer: bool) {
        // SAFETY: pops the clip of the same kind that was pushed on this context.
        unsafe {
            if layer {
                self.dc.PopLayer()
            } else {
                self.dc.PopAxisAlignedClip()
            }
        }
    }

    /// The target's width, its height and its rows of premultiplied BGRA.
    fn read(&self) -> Result<(u32, u32, Vec<u8>)> {
        // SAFETY: a CPU-readable copy of our own target; rows are copied before Unmap releases the mapping.
        unsafe {
            let target = self.target.as_ref().ok_or(Error::from(E_POINTER))?;
            let size = target.GetPixelSize();
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: target.GetPixelFormat(),
                dpiX: self.scale * 96.0,
                dpiY: self.scale * 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let copy = self.dc.CreateBitmap(size, None, 0, &props)?;
            copy.CopyFromBitmap(None, target, None)?;
            let mapped = copy.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut rows = Vec::new();
            for row in 0..size.height {
                let start = mapped.bits.add((row * mapped.pitch) as usize);
                rows.extend_from_slice(std::slice::from_raw_parts(start, size.width as usize * 4));
            }
            copy.Unmap()?;
            Ok((size.width, size.height, rows))
        }
    }

    fn icon(&mut self, icon: L::Icon) -> Result<ID2D1PathGeometry1> {
        if let Some(geometry) = self.icons.get(&icon) {
            return Ok(geometry.clone());
        }
        let geometry = path_geometry(&self.d2d, L::icon(icon), self.bare())?;
        self.icons.insert(icon, geometry.clone());
        Ok(geometry)
    }

    /// The image as a bitmap at least `width` pixels wide, or at its full size if that is smaller.
    /// It is decoded again when a larger size is asked for, so it is never stretched up.
    fn image(&mut self, image: L::Image, width: u32) -> Result<ID2D1Bitmap1> {
        if let Some((bitmap, cached_width)) = self.images.get(&image)
            && *cached_width >= width
        {
            return Ok(bitmap.clone());
        }
        let png = L::image(image);
        // SAFETY: WIC decoding of a 'static byte slice with local out-params, then a Direct2D copy of the pixels.
        let (bitmap, cached_width) = unsafe {
            // WIC is the only part created through COM, so COM is started here, on first use. An "already
            // initialised" answer of either kind is fine.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = wic.CreateStream()?;
            stream.InitializeFromMemory(png)?;
            let frame = wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
                .GetFrame(0)?;
            let (mut full_width, mut full_height) = (0, 0);
            frame.GetSize(&mut full_width, &mut full_height)?;
            // Premultiply first, then scale: scaling straight alpha would bleed the transparent pixels' colour.
            let converter = wic.CreateFormatConverter()?;
            converter.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            if width >= full_width {
                (self.dc.CreateBitmapFromWicBitmap(&converter, None)?, u32::MAX)
            } else {
                let width = width.max(1);
                let height = ((full_height as u64 * width as u64) / full_width as u64).max(1) as u32;
                let scaler = wic.CreateBitmapScaler()?;
                scaler.Initialize(&converter, width, height, WICBitmapInterpolationModeFant)?;
                (self.dc.CreateBitmapFromWicBitmap(&scaler, None)?, width)
            }
        };
        self.images.insert(image, (bitmap.clone(), cached_width));
        Ok(bitmap)
    }
}

/// Draws `scene` as a plain window would, into a bitmap of its own. Returns what `DeviceResources::read` does.
pub(crate) fn draw_offscreen<L: Look>(
    scene: &Scene<L>,
    width: f32,
    scale: f32,
    cleartype: bool,
) -> Result<(u32, u32, Vec<u8>)> {
    let config = Config {
        width: 0.0,
        height: 0.0,
        head: 0.0,
        radius: 0.0,
    };
    let size = [width, scene.height].map(|v| ((v * scale).ceil() as i32).max(1));
    let fonts = Fonts::new(L::font_files())?;
    let mut r = DeviceResources::<L>::build(None, fonts, config, true, size.into(), scale)?;
    r.set_translucent(!cleartype);
    r.render(scene)?;
    r.read()
}

#[cfg(test)]
renderer_tests!();
