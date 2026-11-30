//! Document processing pipeline:
//! 1. Edge detection with Vision (VNDetectDocumentSegmentation / VNDetectRectangles)
//! 2. Perspective correction with Core Image (CIPerspectiveCorrection)
//! 3. Background whitening in Rust (divide-by-estimated-background method)

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColorSpace;
use objc2_core_image::{kCIFormatRGBA8, CIContext, CIFilter, CIImage};
use objc2_foundation::{NSArray, NSDictionary, NSURL};
use objc2_vision::{
    VNDetectDocumentSegmentationRequest, VNDetectRectanglesRequest, VNImageRequestHandler,
    VNRequest,
};

/// Document corners in normalized Vision coordinates (bottom-left origin).
#[derive(Clone, Copy, Debug)]
pub struct Corners {
    pub top_left: CGPoint,
    pub top_right: CGPoint,
    pub bottom_right: CGPoint,
    pub bottom_left: CGPoint,
}

/// Full processing result.
pub struct ProcessedDocument {
    /// RGBA8 pixels, non-premultiplied, row-major.
    pub pixels: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub corners: Option<Corners>,
    /// true if no document was detected (the whole frame was processed).
    pub fallback_full_frame: bool,
}

pub struct ProcessError(pub String);

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Runs a Vision request and returns the first detected rectangle.
fn run_vision_request(ci_image: &CIImage, request: &VNRequest) -> Option<Corners> {
    unsafe {
        let handler = VNImageRequestHandler::initWithCIImage_options(
            VNImageRequestHandler::alloc(),
            ci_image,
            &NSDictionary::new(),
        );
        let arr = NSArray::from_slice(&[request]);
        handler.performRequests_error(&arr).ok()?;

        // `results` exists on both VNDetectDocumentSegmentationRequest and
        // VNDetectRectanglesRequest: read it dynamically.
        let results: Option<Retained<NSArray<objc2_vision::VNRectangleObservation>>> =
            msg_send![request, results];
        let results = results?;
        if results.count() == 0 {
            return None;
        }
        let obs = results.firstObject()?;
        Some(Corners {
            top_left: obs.topLeft(),
            top_right: obs.topRight(),
            bottom_right: obs.bottomRight(),
            bottom_left: obs.bottomLeft(),
        })
    }
}

/// Detects the document in the image. Tries document segmentation first
/// (macOS 15+), then classic rectangle detection.
pub fn detect_document(ci_image: &CIImage) -> Option<Corners> {
    unsafe {
        let engine = std::env::var("DOCPIPE_ENGINE").unwrap_or_default();

        let docseg = |img: &CIImage| -> Option<Corners> {
            let req = VNDetectDocumentSegmentationRequest::new();
            run_vision_request(img, &req)
        };
        let rects = |img: &CIImage| -> Option<Corners> {
            let req = VNDetectRectanglesRequest::new();
            req.setMinimumSize(0.15);
            req.setMaximumObservations(1);
            req.setMinimumConfidence(0.3);
            req.setMinimumAspectRatio(0.2);
            req.setQuadratureTolerance(35.0);
            run_vision_request(img, &req)
        };

        // Default: VNDetectRectanglesRequest — designed for rectangular documents
        // (ID cards, sheets) — in tests it proved more accurate on corners.
        // Fallback: document segmentation (macOS 15+) for irregular shapes.
        // DOCPIPE_ENGINE=docseg reverses the priority.
        if engine == "docseg" {
            docseg(ci_image).or_else(|| rects(ci_image))
        } else {
            rects(ci_image).or_else(|| docseg(ci_image))
        }
    }
}

/// Applies CIPerspectiveCorrection given the detected quad.
fn perspective_correct(ci_image: &CIImage, corners: &Corners) -> Option<Retained<CIImage>> {
    let extent = unsafe { ci_image.extent() };
    let w = extent.size.width;
    let h = extent.size.height;

    // From normalized coordinates (bottom-left origin) to image pixels.
    let px = |p: CGPoint| CGPoint {
        x: p.x * w,
        y: p.y * h,
    };

    unsafe {
        let filter = CIFilter::perspectiveCorrectionFilter();
        let _: () = msg_send![&*filter, setInputImage: ci_image];
        let _: () = msg_send![&*filter, setTopLeft: px(corners.top_left)];
        let _: () = msg_send![&*filter, setTopRight: px(corners.top_right)];
        let _: () = msg_send![&*filter, setBottomRight: px(corners.bottom_right)];
        let _: () = msg_send![&*filter, setBottomLeft: px(corners.bottom_left)];
        let _: () = msg_send![&*filter, setCrop: true];
        filter.outputImage()
    }
}

/// Renders a CIImage into an RGBA8 buffer using Core Image (GPU).
fn render_rgba8(ci_image: &CIImage) -> Result<(Vec<u8>, usize, usize), ProcessError> {
    let extent = unsafe { ci_image.extent() };
    let width = extent.size.width.round() as usize;
    let height = extent.size.height.round() as usize;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(ProcessError(format!(
            "invalid image dimensions: {width}x{height}"
        )));
    }

    let bounds = CGRect {
        origin: extent.origin,
        size: CGSize {
            width: width as f64,
            height: height as f64,
        },
    };

    let mut pixels = vec![0u8; width * height * 4];
    let row_bytes = (width * 4) as isize;
    let context = unsafe { CIContext::context() };
    let color_space = CGColorSpace::new_device_rgb();

    unsafe {
        context.render_toBitmap_rowBytes_bounds_format_colorSpace(
            ci_image,
            std::ptr::NonNull::new(pixels.as_mut_ptr() as *mut _).unwrap(),
            row_bytes,
            bounds,
            kCIFormatRGBA8,
            color_space.as_deref(),
        );
    }
    Ok((pixels, width, height))
}

/// Estimates the background per cell and "divides" the image: paper turns white,
/// ink and printed elements remain. Whiteboard-scan style algorithm.
pub fn whiten_background(pixels: &mut [u8], width: usize, height: usize) {
    // 1. Per-pixel luminance.
    let n = width * height;
    let mut lum = vec![0f32; n];
    for (i, px) in pixels.chunks_exact(4).enumerate() {
        let r = px[0] as f32;
        let g = px[1] as f32;
        let b = px[2] as f32;
        lum[i] = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }

    // 2. Coarse grid: for each cell, paper brightness is estimated
    //    as a high percentile (85th) — robust against text and photos.
    let cell = (width.min(height) / 16).max(8);
    let gw = width.div_ceil(cell);
    let gh = height.div_ceil(cell);
    let mut grid = vec![255f32; gw * gh];
    let mut vals: Vec<f32> = Vec::with_capacity(cell * cell);
    for gy in 0..gh {
        for gx in 0..gw {
            let x0 = gx * cell;
            let y0 = gy * cell;
            let x1 = ((gx + 1) * cell).min(width);
            let y1 = ((gy + 1) * cell).min(height);
            vals.clear();
            for y in y0..y1 {
                let row = y * width;
                vals.extend_from_slice(&lum[row + x0..row + x1]);
            }
            let k = ((vals.len() - 1) as f32 * 0.85) as usize;
            let (_, &mut p85, _) = vals.select_nth_unstable_by(k, |a, b| {
                a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
            });
            grid[gy * gw + gx] = p85;
        }
    }

    // 3. For each pixel: background estimated by bilinear interpolation, then
    //    channels scaled by 255/bg. Background clamped to avoid explosive
    //    divisions in dark areas.
    let cellf = cell as f32;
    let sample_grid = |fx: f32, fy: f32| -> f32 {
        let gx = fx.clamp(0.0, (gw - 1) as f32);
        let gy = fy.clamp(0.0, (gh - 1) as f32);
        let x0 = gx.floor() as usize;
        let y0 = gy.floor() as usize;
        let x1 = (x0 + 1).min(gw - 1);
        let y1 = (y0 + 1).min(gh - 1);
        let tx = gx - x0 as f32;
        let ty = gy - y0 as f32;
        let v00 = grid[y0 * gw + x0];
        let v10 = grid[y0 * gw + x1];
        let v01 = grid[y1 * gw + x0];
        let v11 = grid[y1 * gw + x1];
        let top = v00 + (v10 - v00) * tx;
        let bot = v01 + (v11 - v01) * tx;
        top + (bot - top) * ty
    };

    for y in 0..height {
        let fy = (y as f32 + 0.5) / cellf - 0.5;
        for x in 0..width {
            let fx = (x as f32 + 0.5) / cellf - 0.5;
            let bg = sample_grid(fx, fy).clamp(55.0, 255.0);
            // Full division factor, capped so it cannot blow up.
            let scale_full = (255.0 / bg).min(2.6).powf(0.85);

            let i = (y * width + x) * 4;
            let r = pixels[i] as f32;
            let g = pixels[i + 1] as f32;
            let b = pixels[i + 2] as f32;

            // Saturation: saturated colors (logos, bands, photos, the desk)
            // are NOT paper — they must be preserved. Full whitening only
            // applies to neutral tones (paper/ink).
            let maxc = r.max(g).max(b);
            let minc = r.min(g).min(b);
            let sat = if maxc > 1.0 { (maxc - minc) / maxc } else { 0.0 };
            // 1 below sat 0.18, 0 above 0.42, linear transition.
            let w = ((0.42 - sat) / 0.24).clamp(0.0, 1.0);
            let scale = 1.0 + (scale_full - 1.0) * w;

            for (c, ch) in [(0, r), (1, g), (2, b)] {
                let _ = c;
                let v = ch * scale;
                // Curve toward white to even out nearly-white paper.
                let v = if v > 200.0 {
                    v + (255.0 - v) * ((v - 200.0) / 55.0) * 0.6
                } else {
                    v
                };
                pixels[i + c] = v.clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Moves corners toward the centroid by `frac` — avoids background slivers
/// along the edges after automatic detection.
pub fn inset_corners(corners: &Corners, frac: f64) -> Corners {
    let cx = (corners.top_left.x + corners.top_right.x + corners.bottom_right.x + corners.bottom_left.x) / 4.0;
    let cy = (corners.top_left.y + corners.top_right.y + corners.bottom_right.y + corners.bottom_left.y) / 4.0;
    let f = |p: CGPoint| CGPoint {
        x: p.x + (cx - p.x) * frac,
        y: p.y + (cy - p.y) * frac,
    };
    Corners {
        top_left: f(corners.top_left),
        top_right: f(corners.top_right),
        bottom_right: f(corners.bottom_right),
        bottom_left: f(corners.bottom_left),
    }
}

/// Reprocesses an image with manually chosen corners (no inset).
pub fn reprocess_with_corners(
    ci_image: &CIImage,
    corners: &Corners,
) -> Result<ProcessedDocument, ProcessError> {
    let corrected = perspective_correct(ci_image, corners)
        .ok_or_else(|| ProcessError("perspective correction failed".into()))?;
    let (mut pixels, width, height) = render_rgba8(&corrected)?;
    whiten_background(&mut pixels, width, height);
    Ok(ProcessedDocument {
        pixels,
        width,
        height,
        corners: Some(*corners),
        fallback_full_frame: false,
    })
}

/// Rotates an RGBA8 buffer by multiples of 90 degrees (90 = clockwise, 270 = counter-clockwise).
pub fn rotate_rgba(pixels: &[u8], width: usize, height: usize, degrees: u32) -> (Vec<u8>, usize, usize) {
    match degrees % 360 {
        90 => {
            let (nw, nh) = (height, width);
            let mut out = vec![0u8; pixels.len()];
            for y in 0..height {
                for x in 0..width {
                    let src = (y * width + x) * 4;
                    // clockwise: new_x = h-1-y, new_y = x
                    let dst = (x * nw + (height - 1 - y)) * 4;
                    out[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
                }
            }
            (out, nw, nh)
        }
        180 => {
            let mut out = vec![0u8; pixels.len()];
            for y in 0..height {
                for x in 0..width {
                    let src = (y * width + x) * 4;
                    let dst = ((height - 1 - y) * width + (width - 1 - x)) * 4;
                    out[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
                }
            }
            (out, width, height)
        }
        270 => {
            let (nw, nh) = (height, width);
            let mut out = vec![0u8; pixels.len()];
            for y in 0..height {
                for x in 0..width {
                    let src = (y * width + x) * 4;
                    // counter-clockwise: new_x = y, new_y = w-1-x
                    let dst = ((width - 1 - x) * nw + y) * 4;
                    out[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
                }
            }
            (out, nw, nh)
        }
        _ => (pixels.to_vec(), width, height),
    }
}

/// Full pipeline: load, detect, correct, render, whiten.
pub fn process_document(url: &NSURL) -> Result<(ProcessedDocument, Retained<CIImage>), ProcessError> {
    let ci_image = unsafe { CIImage::imageWithContentsOfURL(url) }
        .ok_or_else(|| ProcessError("cannot read the image".into()))?;

    let corners = detect_document(&ci_image).map(|c| inset_corners(&c, 0.01));
    let fallback = corners.is_none();

    let corrected = match &corners {
        Some(c) => perspective_correct(&ci_image, c)
            .ok_or_else(|| ProcessError("perspective correction failed".into()))?,
        // Fallback: whole frame.
        None => ci_image.clone(),
    };

    let (mut pixels, width, height) = render_rgba8(&corrected)?;
    whiten_background(&mut pixels, width, height);

    Ok((
        ProcessedDocument {
            pixels,
            width,
            height,
            corners,
            fallback_full_frame: fallback,
        },
        ci_image,
    ))
}


#[cfg(test)]
mod tests {
    use super::rotate_rgba;

    /// 2x1 image: pixel A=(10,0,0) B=(20,0,0).
    fn sample() -> (Vec<u8>, usize, usize) {
        (vec![10, 0, 0, 255, 20, 0, 0, 255], 2, 1)
    }

    #[test]
    fn rotate_90_dims_swap() {
        let (px, w, h) = sample();
        let (out, nw, nh) = rotate_rgba(&px, w, h, 90);
        assert_eq!((nw, nh), (1, 2));
        // clockwise: pixel A (0,0) goes to the top (new_x = h-1-y = 0, new_y = x = 0)
        assert_eq!(&out[0..4], &[10, 0, 0, 255]);
        // pixel B (1,0) goes to the bottom (new_y = 1)
        assert_eq!(&out[4..8], &[20, 0, 0, 255]);
    }

    #[test]
    fn rotate_270_inverse_of_90() {
        let (px, w, h) = sample();
        let (r90, nw, nh) = rotate_rgba(&px, w, h, 90);
        let (back, fw, fh) = rotate_rgba(&r90, nw, nh, 270);
        assert_eq!((fw, fh), (w, h));
        assert_eq!(back, px);
    }

    #[test]
    fn rotate_180_twice_identity() {
        let (px, w, h) = sample();
        let (r1, w1, h1) = rotate_rgba(&px, w, h, 180);
        let (r2, w2, h2) = rotate_rgba(&r1, w1, h1, 180);
        assert_eq!((w2, h2), (w, h));
        assert_eq!(r2, px);
    }

    #[test]
    fn rotate_zero_copies() {
        let (px, w, h) = sample();
        let (out, nw, nh) = rotate_rgba(&px, w, h, 0);
        assert_eq!((nw, nh), (w, h));
        assert_eq!(out, px);
    }
}
