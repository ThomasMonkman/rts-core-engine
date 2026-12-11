//! macOS with vsync off: a window's drawables, taken on a thread of their
//! own, so no frame waits for one.
//!
//! A `CAMetalLayer` has three drawables at most and no way to ask for one
//! without waiting. With display sync off a presented drawable still comes
//! back only some time after its present (it looks to be once the GPU has
//! finished its frame and the window server has taken a later one), so a
//! frame that asks for its drawable waits for it (measured: 1.4 ms a frame with three
//! drawables in a 640x480 window that took 0.9 ms to draw, 4.0 ms with two;
//! and now and then a whole run held at the display's refresh rate, a
//! drawable a refresh). So the frames are drawn into a texture of the
//! head's own, as fast as the CPU and GPU make them, and the newest is
//! copied into a drawable whenever one is free: what Vulkan's `Mailbox`
//! does. The frames between are drawn and not shown.
//!
//! The thread here blocks in `nextDrawable` and leaves the drawable in a
//! slot; [`Drawables::take`] empties the slot (never waiting), which sends
//! the thread for the next. [`Drawable::present`] records the copy and the
//! present in a command buffer of the frame's submit, through Metal itself:
//! wgpu's own acquire can't be left waiting on another thread, since it
//! holds the device's fence lock, and every submit on the device waits on
//! that ([`super::present::Presenter::pace`]).
//!
//! wgpu's acquire also tells a window that can't be seen (behind others,
//! the screen locked: `Occluded`), which a frame that never asks it
//! doesn't hear, and winit says nothing of a window that was never seen
//! (made with the screen locked). So the head asks the window itself
//! ([`Drawables::occluded`], as wgpu does) and draws such a window's frames
//! at a hidden window's rate: it drew them flat out, shown to nobody.
//!
//! While the slot is in use nothing else takes the layer's drawables: the
//! head turns it off ([`Drawables::set_wanted`]) before it acquires through
//! wgpu again (vsync on), and while its window is hidden (a hidden window's
//! `nextDrawable` can wait for as long as it is hidden).

use std::sync::{Arc, Condvar, Mutex};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLTexture};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

/// A drawable out of the layer's pool: shown by [`Drawable::present`], or
/// back in the pool when dropped.
pub struct Drawable(Retained<ProtocolObject<dyn CAMetalDrawable>>);

// SAFETY: a drawable is made on the thread here and used on the present
// thread, one at a time (it moves through the slot); Metal's drawables and
// textures may be used from any thread.
unsafe impl Send for Drawable {}

struct Layer(Retained<CAMetalLayer>);

// SAFETY: only `nextDrawable` is called, from the one thread here, which
// Core Animation allows off the main thread (wgpu calls it on whichever
// thread acquires).
unsafe impl Send for Layer {}

#[derive(Default)]
struct Slot {
    ready: Option<Drawable>,
    /// The head shows frames through the slot.
    wanted: bool,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A window's drawables, one waiting at most: see the module docs.
pub struct Drawables {
    shared: Arc<Shared>,
    /// The layer again, for [`Self::occluded`] (the present thread's).
    layer: Layer,
    /// What [`Self::occluded`] last found, and when.
    occluded: std::cell::Cell<(bool, Option<std::time::Instant>)>,
}

/// How long [`Drawables::occluded`]'s answer stands.
const OCCLUSION_CHECK: std::time::Duration = std::time::Duration::from_millis(100);

/// AppKit's `NSWindowOcclusionStateVisible`.
const WINDOW_VISIBLE: usize = 1 << 1;

impl Drawables {
    /// For `surface`'s layer; `None` when it isn't Metal's or the thread
    /// can't start (frames then acquire through wgpu).
    pub fn new(surface: &wgpu::Surface<'_>) -> Option<Self> {
        // SAFETY: the layer is retained here and outlives the hal surface's
        // borrow; it is only asked for drawables.
        let layer = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() }.map(|s| Layer(s.render_layer().lock().clone()))?;
        let shared = Arc::new(Shared::default());
        let theirs = shared.clone();
        let mine = Layer(layer.0.clone());
        std::thread::Builder::new().name("drawables".into()).spawn(move || run(layer, &theirs)).ok()?;
        Some(Self { shared, layer: mine, occluded: Default::default() })
    }

    /// The window can't be seen (no part of it is on a screen that shows
    /// it): asked of the window at most every [`OCCLUSION_CHECK`], the way
    /// wgpu's acquire asks (up from the layer to the one whose delegate is
    /// the view, then the view's window's `occlusionState`). A layer in no
    /// window counts as seen.
    pub fn occluded(&self) -> bool {
        let (was, at) = self.occluded.get();
        if at.is_some_and(|at| at.elapsed() < OCCLUSION_CHECK) {
            return was;
        }
        let mut layer: Option<Retained<objc2_quartz_core::CALayer>> = Some(Retained::into_super(self.layer.0.clone()));
        let mut occluded = false;
        while let Some(l) = layer {
            if let Some(delegate) = l.delegate() {
                // SAFETY: the delegate of a view's layer is the view, which
                // answers `window`; a window answers `occlusionState` (read
                // off the main thread here as in wgpu's Metal acquire).
                let window: Option<Retained<objc2::runtime::NSObject>> = unsafe { objc2::msg_send![&*delegate, window] };
                if let Some(window) = window {
                    // SAFETY: as above.
                    let state: usize = unsafe { objc2::msg_send![&*window, occlusionState] };
                    occluded = state & WINDOW_VISIBLE == 0;
                }
                break;
            }
            layer = l.superlayer();
        }
        self.occluded.set((occluded, Some(std::time::Instant::now())));
        occluded
    }

    /// Whether frames are shown through the slot. Off: the waiting drawable
    /// goes back to the pool, and no more are taken once the one being
    /// waited for has come (and gone back).
    pub fn set_wanted(&self, wanted: bool) {
        let mut slot = self.shared.lock();
        if slot.wanted != wanted {
            slot.wanted = wanted;
            if !wanted {
                slot.ready = None;
            }
            self.shared.wake.notify_all();
        }
    }

    /// The drawable that's free, if one is; the next is then waited for.
    pub fn take(&self) -> Option<Drawable> {
        let taken = self.shared.lock().ready.take();
        if taken.is_some() {
            self.shared.wake.notify_all();
        }
        taken
    }

    /// A drawable, waited for up to `limit` (a frame to save as the window
    /// shows it: `present::Capture::Run`).
    pub fn wait(&self, limit: std::time::Duration) -> Option<Drawable> {
        let start = std::time::Instant::now();
        loop {
            if let Some(d) = self.take() {
                return Some(d);
            }
            if start.elapsed() >= limit {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

impl Drop for Drawables {
    fn drop(&mut self) {
        let mut slot = self.shared.lock();
        slot.closed = true;
        slot.ready = None;
        self.shared.wake.notify_all();
    }
}

/// The thread: a drawable into the slot whenever it is empty and wanted.
fn run(layer: Layer, shared: &Shared) {
    rts_core_engine::engine::tracy::name_current();
    loop {
        {
            let mut slot = shared.lock();
            while !slot.closed && (!slot.wanted || slot.ready.is_some()) {
                slot = shared.wake.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
            if slot.closed {
                return;
            }
        }
        // (Waits here, for as long as the window server keeps them all.)
        let drawable = {
            let _s = rts_core_engine::prof_span!("next drawable");
            autoreleasepool(|_| layer.0.nextDrawable()).map(Drawable)
        };
        let mut slot = shared.lock();
        if slot.closed {
            return;
        }
        if slot.wanted {
            slot.ready = drawable;
        }
        // (None: the layer has no device or size yet; not a busy loop.)
        if slot.ready.is_none() && slot.wanted {
            drop(slot);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

impl Drawable {
    /// Records `frame` copied into the drawable and the drawable's present
    /// in `encoder`, which must hold nothing else (wgpu doesn't mix its own
    /// commands with Metal's in one encoder) and be submitted with the
    /// frame, after the commands that draw `frame`. Returns the drawable to
    /// keep until that submit is done (wgpu's command buffers don't retain
    /// what they use), or `None` if nothing was recorded: the drawable isn't
    /// `frame`'s size or format (the window was resized after it was
    /// taken), and goes back to the pool. `back`: a texture of the same
    /// size and format the drawable is copied into once `frame` is in it
    /// (what the window is given, for a frame to save; the caller keeps it
    /// too).
    pub fn present(self, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Texture, back: Option<&wgpu::Texture>) -> Option<Self> {
        // SAFETY: the hal texture is only read for its Metal handle, which
        // `frame` keeps alive (the caller holds `frame` past the submit).
        let source = unsafe { frame.as_hal::<wgpu::hal::api::Metal>() }?;
        let source = source.raw_handle();
        // SAFETY: as `frame`'s.
        let back = match back {
            Some(b) => Some(unsafe { b.as_hal::<wgpu::hal::api::Metal>() }?),
            None => None,
        };
        let back = back.as_ref().map(|b| b.raw_handle());
        let target = self.0.texture();
        if (target.width(), target.height(), target.pixelFormat()) != (source.width(), source.height(), source.pixelFormat()) {
            return None;
        }
        // SAFETY: the encoder's command buffer is used as Metal allows (a
        // blit encoder opened and ended, then the present); both textures
        // outlive the command buffer (see above).
        let recorded = unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Metal, _, _>(|e| {
                let Some(commands) = e.and_then(|e| e.raw_command_buffer()) else { return false };
                let Some(blit) = commands.blitCommandEncoder() else { return false };
                blit.copyFromTexture_toTexture(source, &target);
                if let Some(back) = back {
                    blit.copyFromTexture_toTexture(&target, back);
                }
                blit.endEncoding();
                commands.presentDrawable(ProtocolObject::from_ref(&*self.0));
                true
            })
        };
        recorded.then_some(self)
    }
}
