//! A scene as an image, without a window: for tests, screenshots and comparing with a prototype.
//!
//! The drawing code is the window's, in the plain mode (`Renderer::plain`): the scene fills the image, with no
//! margin, shadow or rounding. Each call sets up its own device, which takes some milliseconds.

use crate::renderer::draw_offscreen;
use crate::scene::{Look, Scene};
use windows::Win32::Foundation::{E_FAIL, E_POINTER};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Error, Result};

/// Rows from the top, 4 bytes per pixel: straight (not premultiplied) RGBA.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Pixels {
    /// `[r, g, b, a]` at a pixel inside the image.
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y * self.width + x) as usize * 4;
        std::array::from_fn(|k| self.rgba[i + k])
    }
}

/// `width` is in DIPs, like the scene's height; `scale` is pixels per DIP. `cleartype` draws text as a window with an
/// opaque ground does, with this system's settings; without it text is grayscale.
pub fn pixels<L: Look>(scene: &Scene<L>, width: f32, scale: f32, cleartype: bool) -> Result<Pixels> {
    let (width, height, mut rgba) = draw_offscreen(scene, width, scale, cleartype)?;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        let alpha = pixel[3] as u32;
        for value in &mut pixel[..3] {
            let straight = (*value as u32 * 255 + alpha / 2).checked_div(alpha);
            *value = straight.unwrap_or(0).min(255) as u8;
        }
    }
    Ok(Pixels { width, height, rgba })
}

/// `pixels` as a PNG file.
pub fn png<L: Look>(scene: &Scene<L>, width: f32, scale: f32, cleartype: bool) -> Result<Vec<u8>> {
    let Pixels {
        width,
        height,
        mut rgba,
    } = pixels(scene, width, scale, cleartype)?;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2); // the encoder takes BGRA
    }
    // SAFETY: WIC encoding into a memory stream of our own; every pointer passed is a live local.
    unsafe {
        // An "already initialised" answer of either kind is fine.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = SHCreateMemStream(None).ok_or(Error::from(E_POINTER))?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or(Error::from(E_POINTER))?;
        frame.Initialize(None)?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return Err(Error::from(E_FAIL)); // the encoder would read the rows as something else
        }
        frame.WritePixels(height, width * 4, &rgba)?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut length = 0;
        stream.Seek(0, STREAM_SEEK_CUR, Some(&mut length))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut file = vec![0; length as usize];
        let mut read = 0;
        stream
            .Read(file.as_mut_ptr().cast(), file.len() as u32, Some(&mut read))
            .ok()?;
        file.truncate(read as usize);
        Ok(file)
    }
}
