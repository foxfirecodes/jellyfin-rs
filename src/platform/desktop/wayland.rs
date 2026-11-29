use anyhow::{Context, Result, bail};
use eframe::egui;
use gstreamer as gst;
use gstreamer_video::{VideoOverlay, prelude::*};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{fs::File, io::Write, os::fd::AsFd};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::WlCompositor,
        wl_region,
        wl_registry::{self, WlRegistry},
        wl_shm::{self, WlShm},
        wl_shm_pool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::{self, WlSubsurface},
        wl_surface::{self, WlSurface},
    },
};

pub(super) mod subtitle_images;
pub(super) mod subtitles;

pub(super) struct Target {
    connection: Connection,
    surface: WlSurface,
    subsurface: WlSubsurface,
    pixel: WlBuffer,
}

impl Target {
    pub(super) fn new(cc: &eframe::CreationContext<'_>) -> Result<Self> {
        let RawDisplayHandle::Wayland(display) = cc.display_handle()?.as_raw() else {
            bail!("GStreamer Wayland playback requires a native Wayland window");
        };
        let RawWindowHandle::Wayland(window) = cc.window_handle()?.as_raw() else {
            bail!("GStreamer Wayland playback requires a native Wayland window");
        };
        // eframe owns the display and parent. The app joins the playback worker at shutdown.
        let connection = Connection::from_backend(unsafe {
            Backend::from_foreign_display(display.display.as_ptr().cast())
        });
        let parent_id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast()) }?;
        let parent = WlSurface::from_id(&connection, parent_id)?;
        let (globals, events) = registry_queue_init::<Events>(&connection)?;
        let queue = events.handle();
        let compositor: WlCompositor = globals.bind(&queue, 1..=1, ())?;
        let subcompositor: WlSubcompositor = globals.bind(&queue, 1..=1, ())?;
        let shm: WlShm = globals.bind(&queue, 1..=1, ())?;

        // The sink creates children of this surface. A one-pixel buffer maps the parent.
        let mut file = File::from(rustix::fs::memfd_create(
            "jellyfin-wayland-video",
            rustix::fs::MemfdFlags::CLOEXEC,
        )?);
        file.write_all(&0xff000000u32.to_ne_bytes())?;
        let pool = shm.create_pool(file.as_fd(), 4, &queue, ());
        let pixel = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &queue, ());
        pool.destroy();

        let surface = compositor.create_surface(&queue, ());
        let input_region = compositor.create_region(&queue, ());
        surface.set_input_region(Some(&input_region));
        input_region.destroy();
        let subsurface = subcompositor.get_subsurface(&surface, &parent, &queue, ());
        subsurface.place_below(&parent);
        subsurface.set_desync();
        surface.attach(Some(&pixel), 0, 0);
        surface.damage(0, 0, 1, 1);
        surface.commit();
        subcompositor.destroy();
        connection.flush()?;
        Ok(Self {
            connection,
            surface,
            subsurface,
            pixel,
        })
    }

    pub(super) fn sink(&self, size: [usize; 2]) -> Result<gst::Element> {
        let sink = gst::ElementFactory::make("waylandsink")
            .build()
            .context("Could not load the GStreamer waylandsink plugin")?;
        let mut context = gst::Context::new("GstWaylandDisplayHandleContextType", true);
        let display = self
            .connection
            .backend()
            .display_ptr()
            .cast::<std::ffi::c_void>();
        // libwayland supports sharing a display across threads with separate event queues.
        let display = unsafe { display.to_value().into_send_value() };
        context
            .get_mut()
            .expect("new GStreamer context")
            .structure_mut()
            .set_value("display", display);
        sink.set_context(&context);
        // The target and its display outlive playback. VideoOverlay takes a wl_surface pointer.
        unsafe { overlay(&sink).set_window_handle(self.surface.id().as_ptr() as usize) };
        resize(&sink, size)?;
        Ok(sink)
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.subsurface.destroy();
        self.surface.destroy();
        self.pixel.destroy();
        let _ = self.connection.flush();
    }
}

fn overlay(sink: &gst::Element) -> &VideoOverlay {
    sink.dynamic_cast_ref::<VideoOverlay>()
        .expect("waylandsink implements GstVideoOverlay")
}

pub(super) fn resize(sink: &gst::Element, [width, height]: [usize; 2]) -> Result<()> {
    overlay(sink).set_render_rectangle(0, 0, i32::try_from(width)?, i32::try_from(height)?)?;
    Ok(())
}

pub(super) fn size(ctx: &egui::Context, points: egui::Vec2) -> [usize; 2] {
    // Wayland render rectangles use surface coordinates, before the OS display scale.
    let logical = points * ctx.zoom_factor();
    [logical.x, logical.y].map(|dimension| dimension.round().max(1.0) as usize)
}

struct Events;

impl Dispatch<WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Events: ignore WlCompositor);
delegate_noop!(Events: ignore WlSubcompositor);
delegate_noop!(Events: ignore WlShm);
delegate_noop!(Events: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Events: ignore wl_region::WlRegion);
delegate_noop!(Events: ignore wl_surface::WlSurface);
delegate_noop!(Events: ignore wl_subsurface::WlSubsurface);
delegate_noop!(Events: ignore wl_buffer::WlBuffer);
