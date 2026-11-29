use anyhow::{Result, ensure};
use eframe::egui;
use std::{
    ffi::{c_char, c_void},
    ptr::NonNull,
    sync::Arc,
};

pub(in crate::platform::desktop) struct Frame {
    size: [i32; 2],
    parts: Vec<Part>,
}

struct Part {
    pos: [i32; 2],
    pixels: egui::ColorImage,
}

pub(super) struct BitmapCue {
    pub start: i64,
    pub end: i64,
    pub frame: Arc<Frame>,
}

#[derive(Default)]
struct Frames {
    cues: Vec<BitmapCue>,
    bytes: usize,
}

type Emit =
    unsafe extern "C" fn(*mut c_void, i64, i64, i32, i32, i32, i32, i32, i32, *const u8) -> i32;

unsafe extern "C" {
    fn jf_ass_new(script: *mut c_char, size: usize) -> *mut c_void;
    fn jf_ass_free(styled: *mut c_void);
    fn jf_ass_render(
        styled: *mut c_void,
        width: i32,
        height: i32,
        millis: i64,
        emit: Emit,
        out: *mut c_void,
    ) -> i32;
    fn jf_bitmap_decode(
        bytes: *const u8,
        size: usize,
        sup: i32,
        emit: Emit,
        out: *mut c_void,
    ) -> i32;
}

unsafe extern "C" fn emit(
    output: *mut c_void,
    start: i64,
    end: i64,
    canvas_w: i32,
    canvas_h: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    pixels: *const u8,
) -> i32 {
    // The decoder calls synchronously with an exclusive output pointer and
    // keeps each tightly packed RGBA rectangle alive for the call.
    let frames = unsafe { &mut *output.cast::<Frames>() };
    if pixels.is_null() {
        if frames.cues.len() >= 25_000 {
            return -1;
        }
        frames.cues.push(BitmapCue {
            start,
            end,
            frame: Arc::new(Frame {
                size: [canvas_w, canvas_h],
                parts: Vec::new(),
            }),
        });
        return 0;
    }
    let len = width as usize * height as usize * 4;
    frames.bytes += len;
    if frames.bytes > 256 * 1024 * 1024 {
        return -1;
    }
    let Some(cue) = frames.cues.last_mut() else {
        return -1;
    };
    let Some(frame) = Arc::get_mut(&mut cue.frame) else {
        return -1;
    };
    let rgba = unsafe { std::slice::from_raw_parts(pixels, len) };
    frame.parts.push(Part {
        pos: [x, y],
        pixels: egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba),
    });
    0
}

pub(super) fn bitmap(bytes: &[u8], sup: bool) -> Result<Vec<BitmapCue>> {
    let mut frames = Frames::default();
    let result = unsafe {
        jf_bitmap_decode(
            bytes.as_ptr(),
            bytes.len(),
            i32::from(sup),
            emit,
            (&mut frames as *mut Frames).cast(),
        )
    };
    ensure!(
        result == 0 && !frames.cues.is_empty(),
        "Could not decode bitmap subtitles"
    );
    frames.cues.sort_by_key(|cue| cue.start);
    Ok(frames.cues)
}

pub(super) struct Styled {
    renderer: NonNull<c_void>,
    frame: Option<Arc<Frame>>,
}

impl Styled {
    pub fn new(mut script: Vec<u8>) -> Result<Self> {
        let renderer = unsafe { jf_ass_new(script.as_mut_ptr().cast(), script.len()) };
        let renderer = NonNull::new(renderer)
            .ok_or_else(|| anyhow::anyhow!("Could not decode ASS subtitles"))?;
        Ok(Self {
            renderer,
            frame: None,
        })
    }

    pub fn frame(&mut self, millis: i64, [width, height]: [i32; 2]) -> Option<Arc<Frame>> {
        let scale = (1920.0 / f64::from(width))
            .min(1080.0 / f64::from(height))
            .min(1.0);
        let width = (f64::from(width) * scale).round().max(1.0) as i32;
        let height = (f64::from(height) * scale).round().max(1.0) as i32;
        let mut frames = Frames::default();
        let changed = unsafe {
            jf_ass_render(
                self.renderer.as_ptr(),
                width,
                height,
                millis,
                emit,
                (&mut frames as *mut Frames).cast(),
            )
        };
        if changed != 0 {
            self.frame = frames
                .cues
                .pop()
                .map(|cue| cue.frame)
                .filter(|frame| !frame.parts.is_empty());
        }
        self.frame.clone()
    }
}

impl Drop for Styled {
    fn drop(&mut self) {
        unsafe { jf_ass_free(self.renderer.as_ptr()) };
    }
}

pub(in crate::platform::desktop) struct Textures {
    frame: Arc<Frame>,
    images: Vec<egui::TextureHandle>,
}

impl Textures {
    pub fn paint(slot: &mut Option<Self>, ui: &egui::Ui, rect: egui::Rect, frame: Arc<Frame>) {
        let [width, height] = frame.size;
        if width <= 0 || height <= 0 {
            return;
        }
        if slot
            .as_ref()
            .is_none_or(|cached| !Arc::ptr_eq(&cached.frame, &frame))
        {
            let images = frame
                .parts
                .iter()
                .map(|part| {
                    ui.ctx().load_texture(
                        "subtitle",
                        part.pixels.clone(),
                        egui::TextureOptions::LINEAR,
                    )
                })
                .collect();
            *slot = Some(Self {
                frame: frame.clone(),
                images,
            });
        }
        let scale = (rect.width() / width as f32).min(rect.height() / height as f32);
        let origin = rect.center() - egui::vec2(width as f32, height as f32) * (scale * 0.5);
        for (part, texture) in frame.parts.iter().zip(&slot.as_ref().unwrap().images) {
            let pos = origin + egui::vec2(part.pos[0] as f32, part.pos[1] as f32) * scale;
            let size = egui::vec2(part.pixels.size[0] as f32, part.pixels.size[1] as f32) * scale;
            ui.painter_at(rect).image(
                texture.id(),
                egui::Rect::from_min_size(pos, size),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
    }
}
