//! Embedded application icons and pixel-format helpers for the tray.

/// Tray icon PNG, embedded so the release binary stays self-contained.
pub const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/icons/icon_32.png");
/// Slightly larger tray pixmap for HiDPI panels.
pub const TRAY_ICON_PNG_HIDPI: &[u8] = include_bytes!("../assets/icons/icon_64.png");

/// Decoded RGBA8 image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes a PNG into tightly packed RGBA8 pixels.
pub fn decode_png(png: &[u8]) -> Result<RgbaImage, String> {
    let image = image::load_from_memory(png).map_err(|e| format!("invalid PNG: {e}"))?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(RgbaImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Converts RGBA8 pixels to the ARGB32 layout StatusNotifierItem expects.
pub fn rgba_to_argb(rgba: &[u8]) -> Vec<u8> {
    let mut argb = rgba.to_vec();
    for pixel in argb.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    argb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_argb_rotates_each_pixel() {
        // RGBA red, then semi-transparent green.
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128];
        assert_eq!(rgba_to_argb(&rgba), vec![255, 255, 0, 0, 128, 0, 255, 0]);
    }

    #[test]
    fn embedded_tray_icon_decodes() {
        let image = decode_png(TRAY_ICON_PNG).expect("icon_32.png");
        assert_eq!((image.width, image.height), (32, 32));
        assert_eq!(image.rgba.len(), 32 * 32 * 4);
    }

    #[test]
    fn embedded_hidpi_tray_icon_decodes() {
        let image = decode_png(TRAY_ICON_PNG_HIDPI).expect("icon_64.png");
        assert_eq!((image.width, image.height), (64, 64));
        assert_eq!(image.rgba.len(), 64 * 64 * 4);
    }
}
