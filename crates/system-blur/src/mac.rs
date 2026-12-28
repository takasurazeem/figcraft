//! Core Image, by its Objective-C interface.
#![allow(unsafe_code, reason = "Core Image has no safe wrapper; each block says why it is sound")]

use std::ffi::c_void;
use std::sync::OnceLock;

use objc2::encode::{Encoding, RefEncode};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject};
use objc2::{class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSData, NSDictionary, NSNull, NSNumber, NSString};

use crate::Picture;

#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {
    static kCIFormatRGBA8: i32;
    static kCIFormatRGBAh: i32;
    static kCIFormatRGBAf: i32;
    static kCIContextWorkingFormat: &'static NSString;
    static kCIContextWorkingColorSpace: &'static NSString;
    static kCIContextCacheIntermediates: &'static NSString;
    static kCIContextUseSoftwareRenderer: &'static NSString;
}

/// A `CGColorSpace`, of which only none is passed here.
#[repr(C)]
struct ColorSpace {
    opaque: [u8; 0],
}

// SAFETY: this is how Objective-C describes a `CGColorSpaceRef`.
unsafe impl RefEncode for ColorSpace {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGColorSpace", &[]));
}

/// The one `CIContext`: making one takes long.
struct Context(Retained<NSObject>);

// SAFETY: a `CIContext` is immutable and documented to be safe to share among threads.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

/// A context that works in 16-bit numbers, leaves the colours as they are and draws without the graphics processor: as fast at the
/// sizes there are here, and the same on every Mac.
fn context() -> Option<&'static NSObject> {
    static CONTEXT: OnceLock<Option<Context>> = OnceLock::new();
    let made = CONTEXT.get_or_init(|| {
        // SAFETY: a constant of the framework, set before any code of ours runs.
        let format = unsafe { kCIFormatRGBAh };
        // SAFETY: as above.
        let format_key = unsafe { kCIContextWorkingFormat };
        // SAFETY: as above.
        let space_key = unsafe { kCIContextWorkingColorSpace };
        // SAFETY: as above.
        let cache_key = unsafe { kCIContextCacheIntermediates };
        // SAFETY: as above.
        let software_key = unsafe { kCIContextUseSoftwareRenderer };
        let (format, none) = (NSNumber::new_i32(format), NSNull::null());
        let (no, yes) = (NSNumber::new_bool(false), NSNumber::new_bool(true));
        let options: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[format_key, space_key, cache_key, software_key],
            &[format.as_ref(), none.as_ref(), no.as_ref(), yes.as_ref()],
        );
        // SAFETY: the class method takes a dictionary of options and returns an autoreleased context or nil.
        let made: Option<Retained<NSObject>> = unsafe { msg_send![class!(CIContext), contextWithOptions: &*options] };
        made.map(Context)
    });
    made.as_ref().map(|c| &*c.0)
}

pub fn numbers(picture: Picture<'_>, sigma: f64, alone: bool, pixels: usize) -> Option<Vec<[f32; 4]>> {
    let context = context()?;
    let (width, height) = (picture.width as usize, picture.height as usize);
    let [x, y, w, h] = picture.part.map(|v| v as usize);
    let row = |y: usize| (y * width + x) * 4..(y * width + x + w) * 4;
    // Upside down, as it lies in an app whose rows count from the top: that shows where the larger pixels of a wide blur start.
    let part: Vec<u8> = (y..y + h).rev().filter_map(|y| picture.rgba.get(row(y))).flatten().copied().collect();
    if part.len() != w * h * 4 {
        return None;
    }
    let mut out = vec![[0.0; 4]; pixels];
    autoreleasepool(|_| {
        let soft = blurred(&part, (w, h), sigma, alone)?;
        // The larger pixels of a wide blur count from where what is asked for starts: the part is asked for by itself.
        let own = drawn(context, &soft, (0.0, 0.0), (w, h));
        if (w, h) == (width, height) {
            out = own.chunks_exact(width).rev().flatten().copied().collect();
            return Some(());
        }
        // The part starts at the origin, and the system counts rows from the last, which is the first here.
        let all = drawn(context, &soft, (-(x as f64), -(y as f64)), (width, height));
        out = all.chunks_exact(width).rev().flatten().copied().collect();
        for (to, from) in out.chunks_exact_mut(width).skip(y).zip(own.chunks_exact(w).rev()) {
            to.get_mut(x..x + w)?.copy_from_slice(from);
        }
        Some(())
    })?;
    out.iter_mut().flatten().for_each(|v| *v *= 255.0);
    Some(out)
}

/// The `w` × `h` pixels `rgba` as an image, blurred.
fn blurred(rgba: &[u8], (w, h): (usize, usize), sigma: f64, alone: bool) -> Option<Retained<NSObject>> {
    let (data, row) = (NSData::with_bytes(rgba), rgba.len() / h);
    let (size, none) = (CGSize::new(w as f64, h as f64), std::ptr::null_mut::<ColorSpace>());
    // SAFETY: a constant of the framework.
    let format = unsafe { kCIFormatRGBA8 };
    // SAFETY: the data, which the image keeps, holds `h` rows of `row` bytes, `w` pixels of four in each; no colour space is
    // allowed and leaves the colours alone.
    let image: Option<Retained<NSObject>> =
        unsafe { msg_send![class!(CIImage), imageWithBitmapData: &*data, bytesPerRow: row, size: size, format: format, colorSpace: none] };
    let image = image?;
    // SAFETY: a method without arguments that returns an image.
    let on: Retained<NSObject> = unsafe { msg_send![&*image, imageByClampingToExtent] };
    let image = if alone { image } else { on };
    // SAFETY: a method that takes a number and returns an image.
    unsafe { msg_send![&*image, imageByApplyingGaussianBlurWithSigma: sigma] }
}

/// The `w` × `h` pixels of `image` from `at`, in numbers of 32 bits.
fn drawn(context: &NSObject, image: &NSObject, at: (f64, f64), (w, h): (usize, usize)) -> Vec<[f32; 4]> {
    let mut out = vec![[0.0_f32; 4]; w * h];
    let bounds = CGRect::new(CGPoint::new(at.0, at.1), CGSize::new(w as f64, h as f64));
    let (to, row) = (out.as_mut_ptr().cast::<c_void>(), (w * size_of::<[f32; 4]>()).cast_signed());
    // SAFETY: a constant of the framework.
    let format = unsafe { kCIFormatRGBAf };
    // SAFETY: `out` has room for `h` rows of `row` bytes, `w` pixels of four 32-bit numbers in each, which is what this format
    // writes; no colour space is allowed.
    let () = unsafe {
        msg_send![context, render: image, toBitmap: to, rowBytes: row, bounds: bounds, format: format, colorSpace: std::ptr::null_mut::<ColorSpace>()]
    };
    out
}
