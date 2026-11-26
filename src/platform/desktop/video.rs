use super::Mpv;
use anyhow::{Result, ensure};
use eframe::egui::{Color32, ColorImage};
use libloading::Library;
use std::{
    ffi::{c_int, c_void},
    mem::size_of,
    ptr::{self, NonNull},
    slice,
};

const API_TYPE: c_int = 1;
const BLOCK_FOR_TARGET_TIME: c_int = 12;
const SW_SIZE: c_int = 17;
const SW_FORMAT: c_int = 18;
const SW_STRIDE: c_int = 19;
const SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

impl Param {
    fn new<T>(kind: c_int, value: &mut T) -> Self {
        Self {
            kind,
            data: ptr::from_mut(value).cast(),
        }
    }

    const END: Self = Self {
        kind: 0,
        data: ptr::null_mut(),
    };
}

pub(super) struct RenderApi {
    create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut Param) -> c_int,
    update: unsafe extern "C" fn(*mut c_void) -> u64,
    render: unsafe extern "C" fn(*mut c_void, *mut Param) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
}

impl RenderApi {
    pub(super) fn load(library: &Library) -> Result<Self> {
        // SAFETY: The signatures match mpv/render.h and the caller owns the library.
        unsafe {
            Ok(Self {
                create: *library.get(b"mpv_render_context_create\0")?,
                update: *library.get(b"mpv_render_context_update\0")?,
                render: *library.get(b"mpv_render_context_render\0")?,
                free: *library.get(b"mpv_render_context_free\0")?,
            })
        }
    }
}

// mpv's software renderer can write directly into rows aligned to 64 bytes.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Aligned([u8; 64]);

pub(super) struct Video<'a> {
    api: &'a RenderApi,
    context: NonNull<c_void>,
    pixels: Vec<Aligned>,
    size: [usize; 2],
    needs_resize: bool,
    has_frame: bool,
}

impl<'a> Video<'a> {
    pub(super) fn new(mpv: &'a Mpv) -> Result<Self> {
        let api = &mpv.api.render;
        let mut context = ptr::null_mut();
        let mut params = [
            Param {
                kind: API_TYPE,
                data: c"sw".as_ptr().cast_mut().cast(),
            },
            Param::END,
        ];
        // SAFETY: mpv is initialized and the parameter list is null-terminated.
        let result =
            unsafe { (api.create)(&mut context, mpv.handle.as_ptr(), params.as_mut_ptr()) };
        ensure!(
            result >= 0,
            "Could not create embedded video (libmpv error {result})"
        );
        let context = NonNull::new(context).expect("mpv returned a video context");
        Ok(Self {
            api,
            context,
            pixels: Vec::new(),
            size: [16, 9],
            needs_resize: true,
            has_frame: false,
        })
    }

    pub(super) fn resize(&mut self, size: [usize; 2]) {
        if self.size != size {
            self.size = size;
            self.needs_resize = true;
        }
    }

    pub(super) fn render(&mut self) -> Result<Option<ColorImage>> {
        // SAFETY: The renderer is live and all render calls use the same worker thread.
        let new_frame = unsafe { (self.api.update)(self.context.as_ptr()) } & UPDATE_FRAME != 0;
        if !(new_frame || (self.has_frame && self.needs_resize)) {
            return Ok(None);
        }
        self.has_frame = true;
        self.needs_resize = false;
        let [width, height] = self.size;
        let mut size = [width as c_int, height as c_int];
        let mut stride = (width * 4).next_multiple_of(size_of::<Aligned>());
        self.pixels
            .resize(stride * height / size_of::<Aligned>(), Aligned([0; 64]));
        let mut block = 0 as c_int;
        let mut params = [
            Param::new(SW_SIZE, &mut size),
            Param {
                kind: SW_FORMAT,
                data: c"rgb0".as_ptr().cast_mut().cast(),
            },
            Param::new(SW_STRIDE, &mut stride),
            Param {
                kind: SW_POINTER,
                data: self.pixels.as_mut_ptr().cast(),
            },
            Param::new(BLOCK_FOR_TARGET_TIME, &mut block),
            Param::END,
        ];
        // SAFETY: The allocation covers every aligned row, including the final padding.
        let result = unsafe { (self.api.render)(self.context.as_ptr(), params.as_mut_ptr()) };
        ensure!(
            result >= 0,
            "Could not draw embedded video (libmpv error {result})"
        );
        // SAFETY: Aligned has no padding and every byte is initialized.
        let bytes =
            unsafe { slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), stride * height) };
        let pixels: Vec<_> = bytes
            .chunks_exact(stride)
            .flat_map(|row| row[..width * 4].as_chunks::<4>().0)
            .map(|pixel| Color32::from_rgb(pixel[0], pixel[1], pixel[2]))
            .collect();
        Ok(Some(ColorImage::new(self.size, pixels)))
    }
}

impl Drop for Video<'_> {
    fn drop(&mut self) {
        // SAFETY: The context is uniquely owned and the libmpv library still lives.
        unsafe { (self.api.free)(self.context.as_ptr()) };
    }
}
