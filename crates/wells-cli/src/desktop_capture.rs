//! User-triggered window screenshots with optional redaction for `wells desktop screenshot`
//! (F41, ADR-0031).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::{Rgba, RgbaImage};
use wells_protocol::desktop::{DesktopCaptureResult, DesktopRedactRegion};

pub(crate) const ENV_WELLS_SCREENCAPTURE: &str = "WELLS_SCREENCAPTURE";
const DEFAULT_SCREENCAPTURE: &str = "/usr/sbin/screencapture";
const REDACT_FILL: Rgba<u8> = Rgba([0, 0, 0, 255]);

/// Inclusive-exclusive pixel rectangle inside a captured image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

/// Outcome of a saved screenshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScreenshotReport {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub redacted_regions: usize,
}

/// Maps logical window regions onto image pixels, rounding outward so masks fully cover text.
pub(crate) fn pixel_rects(
    regions: &[DesktopRedactRegion],
    logical_size: (f32, f32),
    image_size: (u32, u32),
) -> Vec<PixelRect> {
    let (logical_w, logical_h) = logical_size;
    let (image_w, image_h) = image_size;
    if logical_w <= 0.0 || logical_h <= 0.0 || image_w == 0 || image_h == 0 {
        return Vec::new();
    }
    let sx = image_w as f32 / logical_w;
    let sy = image_h as f32 / logical_h;
    let clamp = |value: f32, max: u32| value.max(0.0).min(max as f32) as u32;
    regions
        .iter()
        .map(|region| {
            let r = region.rect;
            PixelRect {
                x0: clamp((r.x * sx).floor(), image_w),
                y0: clamp((r.y * sy).floor(), image_h),
                x1: clamp(((r.x + r.width) * sx).ceil(), image_w),
                y1: clamp(((r.y + r.height) * sy).ceil(), image_h),
            }
        })
        .filter(|rect| rect.x1 > rect.x0 && rect.y1 > rect.y0)
        .collect()
}

/// Paints every rect with an opaque fill.
pub(crate) fn apply_redaction(image: &mut RgbaImage, rects: &[PixelRect]) {
    for rect in rects {
        for y in rect.y0..rect.y1.min(image.height()) {
            for x in rect.x0..rect.x1.min(image.width()) {
                image.put_pixel(x, y, REDACT_FILL);
            }
        }
    }
}

/// Validates the screenshot destination before anything is captured.
pub(crate) fn validate_destination(path: &Path) -> Result<(), String> {
    let is_png = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    if !is_png {
        return Err(format!(
            "screenshot path must end in .png: {}",
            path.display()
        ));
    }
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    if !parent.is_dir() {
        return Err(format!("directory does not exist: {}", parent.display()));
    }
    if path.is_dir() {
        return Err(format!(
            "screenshot path is a directory: {}",
            path.display()
        ));
    }
    Ok(())
}

fn temp_path_for(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("screenshot.png");
    dest.with_file_name(format!(".{name}.wells-{}.tmp.png", std::process::id()))
}

/// Runs `screencapture -x -o -l <window>` (or `$WELLS_SCREENCAPTURE`) into `dest`.
pub(crate) fn run_screencapture(window_number: u64, dest: &Path) -> Result<(), String> {
    let program =
        std::env::var(ENV_WELLS_SCREENCAPTURE).unwrap_or_else(|_| DEFAULT_SCREENCAPTURE.to_owned());
    let output = Command::new(&program)
        .args(["-x", "-o", "-t", "png"])
        .arg(format!("-l{window_number}"))
        .arg(dest)
        .output()
        .map_err(|err| format!("failed to run {program}: {err}"))?;
    let produced = fs::metadata(dest).map(|m| m.len() > 0).unwrap_or(false);
    if output.status.success() && produced {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(format!(
        "{program} could not capture window {window_number} ({}){}; grant Screen Recording \
         permission to this terminal in System Settings > Privacy & Security",
        output.status,
        if stderr.is_empty() {
            String::new()
        } else {
            format!(": {stderr}")
        }
    ))
}

/// Captures, optionally redacts, and atomically saves the screenshot; never leaves an
/// unredacted file behind when redaction was requested.
pub(crate) fn save_screenshot<F>(
    capture: &DesktopCaptureResult,
    dest: &Path,
    redact: bool,
    capturer: F,
) -> Result<ScreenshotReport, String>
where
    F: FnOnce(u64, &Path) -> Result<(), String>,
{
    validate_destination(dest)?;
    let window_number = capture.native_window_number.ok_or_else(|| {
        format!(
            "window {} has no native macOS window to capture (is it minimized or headless?)",
            capture.window
        )
    })?;
    if redact && capture.redact_regions.is_empty() {
        return Err(
            "redaction was requested but the window reported no regions to mask; refusing to \
             save an unredacted screenshot"
                .to_owned(),
        );
    }
    let tmp = temp_path_for(dest);
    let result = capture_into(capture, &tmp, dest, redact, window_number, capturer);
    if result.is_err()
        && let Err(err) = fs::remove_file(&tmp)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!(
            "warning: failed to remove temporary capture {}: {err}",
            tmp.display()
        );
    }
    result
}

fn capture_into<F>(
    capture: &DesktopCaptureResult,
    tmp: &Path,
    dest: &Path,
    redact: bool,
    window_number: u64,
    capturer: F,
) -> Result<ScreenshotReport, String>
where
    F: FnOnce(u64, &Path) -> Result<(), String>,
{
    capturer(window_number, tmp)?;
    fs::set_permissions(tmp, fs::Permissions::from_mode(0o600))
        .map_err(|err| format!("failed to restrict {}: {err}", tmp.display()))?;
    let mut image = image::open(tmp)
        .map_err(|err| format!("captured file is not a readable PNG: {err}"))?
        .to_rgba8();
    let mut redacted_regions = 0;
    if redact {
        let logical = (capture.bounds.width, capture.bounds.height);
        let rects = pixel_rects(&capture.redact_regions, logical, image.dimensions());
        if rects.is_empty() {
            return Err("no redaction region overlaps the captured image; refusing to save".into());
        }
        apply_redaction(&mut image, &rects);
        redacted_regions = rects.len();
        image
            .save_with_format(tmp, image::ImageFormat::Png)
            .map_err(|err| format!("failed to write redacted PNG: {err}"))?;
    }
    fs::rename(tmp, dest).map_err(|err| format!("failed to save {}: {err}", dest.display()))?;
    Ok(ScreenshotReport {
        path: dest.to_path_buf(),
        width: image.width(),
        height: image.height(),
        redacted_regions,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use wells_protocol::desktop::DesktopRect;

    use super::*;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("wdcap-{}-{seq}", std::process::id()));
            fs::create_dir_all(&path).expect("mkdir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup {}: {err}", self.0.display());
            }
        }
    }

    fn region(x: f32, y: f32, width: f32, height: f32) -> DesktopRedactRegion {
        DesktopRedactRegion {
            kind: "content".to_owned(),
            rect: DesktopRect {
                x,
                y,
                width,
                height,
            },
        }
    }

    fn capture(regions: Vec<DesktopRedactRegion>, native: Option<u64>) -> DesktopCaptureResult {
        DesktopCaptureResult {
            window: 1,
            native_window_number: native,
            bounds: DesktopRect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 50.0,
            },
            scale_factor: 2.0,
            redact_regions: regions,
        }
    }

    fn white_png(path: &Path, w: u32, h: u32) -> Result<(), String> {
        RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]))
            .save(path)
            .map_err(|err| err.to_string())
    }

    #[test]
    fn pixel_rects_scale_round_outward_and_clamp() {
        let rects = pixel_rects(
            &[
                region(10.2, 5.0, 20.5, 10.0),
                region(90.0, 40.0, 50.0, 50.0),
            ],
            (100.0, 50.0),
            (200, 100),
        );
        assert_eq!(
            rects,
            vec![
                PixelRect {
                    x0: 20,
                    y0: 10,
                    x1: 62,
                    y1: 30
                },
                PixelRect {
                    x0: 180,
                    y0: 80,
                    x1: 200,
                    y1: 100
                },
            ]
        );
    }

    #[test]
    fn pixel_rects_drop_empty_offscreen_and_degenerate_inputs() {
        assert!(
            pixel_rects(&[region(200.0, 0.0, 10.0, 10.0)], (100.0, 50.0), (200, 100)).is_empty()
        );
        assert!(pixel_rects(&[region(0.0, 0.0, 0.0, 10.0)], (100.0, 50.0), (200, 100)).is_empty());
        assert!(pixel_rects(&[region(0.0, 0.0, 10.0, 10.0)], (0.0, 50.0), (200, 100)).is_empty());
        assert!(pixel_rects(&[region(0.0, 0.0, 10.0, 10.0)], (100.0, 50.0), (0, 100)).is_empty());
    }

    #[test]
    fn destination_must_be_png_in_existing_dir() {
        let dir = TempDir::new();
        assert!(validate_destination(&dir.0.join("shot.png")).is_ok());
        assert!(validate_destination(&dir.0.join("shot.PNG")).is_ok());
        assert!(
            validate_destination(&dir.0.join("shot.jpg"))
                .unwrap_err()
                .contains(".png")
        );
        assert!(
            validate_destination(&dir.0.join("missing").join("shot.png"))
                .unwrap_err()
                .contains("does not exist")
        );
    }

    #[test]
    fn save_masks_regions_and_keeps_rest_of_frame() {
        let dir = TempDir::new();
        let dest = dir.0.join("shot.png");
        let report = save_screenshot(
            &capture(vec![region(0.0, 0.0, 50.0, 25.0)], Some(42)),
            &dest,
            true,
            |number, path| {
                assert_eq!(number, 42);
                white_png(path, 200, 100)
            },
        )
        .expect("save");
        assert_eq!(
            (report.width, report.height, report.redacted_regions),
            (200, 100, 1)
        );
        let saved = image::open(&dest).expect("open").to_rgba8();
        assert_eq!(*saved.get_pixel(0, 0), REDACT_FILL);
        assert_eq!(*saved.get_pixel(99, 49), REDACT_FILL);
        assert_eq!(*saved.get_pixel(100, 50), Rgba([255, 255, 255, 255]));
        let mode = fs::metadata(&dest).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn save_refuses_unmaskable_or_uncapturable_windows_without_leaving_files() {
        let dir = TempDir::new();
        let dest = dir.0.join("shot.png");
        let never = |_: u64, _: &Path| -> Result<(), String> { panic!("must not capture") };
        let err = save_screenshot(&capture(vec![], None), &dest, false, never).unwrap_err();
        assert!(err.contains("no native macOS window"), "{err}");
        let err = save_screenshot(&capture(vec![], Some(1)), &dest, true, never).unwrap_err();
        assert!(err.contains("refusing"), "{err}");

        let err = save_screenshot(
            &capture(vec![region(500.0, 500.0, 5.0, 5.0)], Some(1)),
            &dest,
            true,
            |_, path| white_png(path, 200, 100),
        )
        .unwrap_err();
        assert!(err.contains("refusing"), "{err}");
        let err = save_screenshot(&capture(vec![], Some(1)), &dest, false, |_, path| {
            fs::write(path, b"not a png").map_err(|e| e.to_string())
        })
        .unwrap_err();
        assert!(err.contains("not a readable PNG"), "{err}");
        let err = save_screenshot(&capture(vec![], Some(1)), &dest, false, |_, _| {
            Err("permission denied".to_owned())
        })
        .unwrap_err();
        assert_eq!(err, "permission denied");
        let leftovers: Vec<_> = fs::read_dir(&dir.0).expect("read").collect();
        assert!(
            leftovers.is_empty(),
            "no partial or unredacted file may remain"
        );
    }
}
