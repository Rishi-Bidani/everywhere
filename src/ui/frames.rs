//! Frames for animations, one each time the screen is redrawn.
//!
//! A window timer ticks every 15.6 ms however short it's asked for, which beats against a 60 Hz
//! screen and leaves some frames moving twice as far as others. Waiting on the compositor instead
//! moves things once per refresh, at whatever rate the screen runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::Win32::Graphics::Dwm::DwmFlush;

#[derive(Default)]
struct Shared {
    /// Whether frames are wanted, and the thread waits on it while they aren't.
    running: Mutex<bool>,
    wake: Condvar,
    /// A frame was posted and not yet drawn, so a busy window isn't sent a pile of them.
    posted: AtomicBool,
}

pub struct Frames {
    shared: Arc<Shared>,
}

impl Frames {
    /// Posts `post`'s message once per frame while started.
    pub fn new(post: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let ours = shared.clone();
        std::thread::spawn(move || {
            loop {
                {
                    let mut running = ours.running.lock().unwrap();
                    while !*running {
                        running = ours.wake.wait(running).unwrap();
                    }
                }
                // SAFETY: plain call; it returns once the compositor has drawn the next frame.
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(Duration::from_millis(16));
                }
                if !ours.posted.swap(true, Ordering::AcqRel) {
                    post();
                }
            }
        });
        Self { shared }
    }

    pub fn start(&self) {
        *self.shared.running.lock().unwrap() = true;
        self.shared.wake.notify_one();
    }

    pub fn stop(&self) {
        *self.shared.running.lock().unwrap() = false;
    }

    /// Called on each frame, so the next one can be posted.
    pub fn arrived(&self) {
        self.shared.posted.store(false, Ordering::Release);
    }
}
