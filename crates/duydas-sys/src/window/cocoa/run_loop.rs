//! The main thread's run loop: waking it, hearing when it is about to sleep, and timing frames.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// `kCFRunLoopBeforeWaiting`.
const BEFORE_WAITING: usize = 1 << 5;
/// Before AppKit draws its views (600,000) and Core Animation commits (2,000,000), so a frame
/// reaches the screen together with the resize it is for.
const OBSERVER_ORDER: isize = 500_000;
/// Seconds that never pass.
const NEVER: f64 = 1e10;

type Ref = *mut c_void;
type Perform = extern "C" fn(*mut c_void);
type Observe = extern "C" fn(Ref, usize, *mut c_void);
type Fire = extern "C" fn(Ref, *mut c_void);

/// `CFRunLoopSourceContext`.
#[repr(C)]
struct SourceContext {
    version: isize,
    info: *mut c_void,
    /// retain, release, copyDescription, equal, hash, schedule and cancel: all optional.
    unused: [*const c_void; 7],
    perform: Perform,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: Ref;
    fn CFRunLoopGetMain() -> Ref;
    fn CFRunLoopWakeUp(run_loop: Ref);
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    fn CFRunLoopAddObserver(run_loop: Ref, observer: Ref, mode: Ref);
    fn CFRunLoopAddTimer(run_loop: Ref, timer: Ref, mode: Ref);
    fn CFRunLoopSourceCreate(allocator: Ref, order: isize, context: *mut SourceContext) -> Ref;
    fn CFRunLoopSourceSignal(source: Ref);
    fn CFRunLoopSourceInvalidate(source: Ref);
    fn CFRunLoopObserverCreate(
        allocator: Ref,
        activities: usize,
        repeats: u8,
        order: isize,
        callout: Observe,
        context: *mut c_void,
    ) -> Ref;
    fn CFRunLoopObserverInvalidate(observer: Ref);
    fn CFRunLoopTimerCreate(
        allocator: Ref,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: Fire,
        context: *mut c_void,
    ) -> Ref;
    fn CFRunLoopTimerInvalidate(timer: Ref);
    fn CFRunLoopTimerSetNextFireDate(timer: Ref, fire_date: f64);
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFRelease(object: *const c_void);
}

/// A Core Foundation object this value owns a reference to.
#[derive(Debug)]
struct Owned(NonNull<c_void>);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: gives back the reference this value owns.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

/// What wakes the loop from other threads.
#[derive(Debug, Default)]
pub(super) struct WakeTarget {
    state: Mutex<WakeState>,
}

#[derive(Debug, Default)]
struct WakeState {
    /// The source to signal, until the window is gone.
    source: Option<Source>,
    /// A wake was sent and not delivered yet.
    pending: bool,
}

#[derive(Debug)]
struct Source(NonNull<c_void>);

// SAFETY: signaling a run loop source is allowed from every thread.
unsafe impl Send for Source {}

impl WakeTarget {
    fn lock(&self) -> MutexGuard<'_, WakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the loop, or returns false if the window is gone.
    pub(super) fn wake(&self) -> bool {
        let mut state = self.lock();
        let Some(source) = &state.source else {
            return false;
        };
        if !state.pending {
            // SAFETY: the source is live: the run loop's owner takes it from here first.
            unsafe { CFRunLoopSourceSignal(source.0.as_ptr()) };
            // SAFETY: no preconditions.
            let main = unsafe { CFRunLoopGetMain() };
            // SAFETY: the main run loop lives as long as the process; any thread may wake it.
            unsafe { CFRunLoopWakeUp(main) };
            state.pending = true;
        }
        true
    }

    /// The wake reached the loop: the next one counts again.
    pub(super) fn delivered(&self) {
        self.lock().pending = false;
    }
}

/// The window's part of the main run loop. It works in the modes AppKit tracks the mouse in as
/// well, so the window goes on while the user resizes it.
#[derive(Debug)]
pub(super) struct RunLoop {
    source: Owned,
    observer: Owned,
    timer: Owned,
    target: Arc<WakeTarget>,
}

impl RunLoop {
    /// `wake` runs after a wake, `waiting` before the loop sleeps, and `fire` when the timer
    /// goes off.
    pub(super) fn new(wake: Perform, waiting: Observe, fire: Fire) -> Option<Self> {
        let null = ptr::null_mut();
        let mut context = SourceContext {
            version: 0,
            info: null,
            unused: [ptr::null(); 7],
            perform: wake,
        };
        // SAFETY: the context is a live struct of version 0, which the call copies.
        let source = unsafe { CFRunLoopSourceCreate(null, 0, &raw mut context) };
        let source = Owned(NonNull::new(source)?);
        // SAFETY: plain values and a function of the type the call declares.
        let observer = unsafe {
            CFRunLoopObserverCreate(null, BEFORE_WAITING, 1, OBSERVER_ORDER, waiting, null)
        };
        let observer = Owned(NonNull::new(observer)?);
        // SAFETY: no preconditions.
        let never = unsafe { CFAbsoluteTimeGetCurrent() } + NEVER;
        // SAFETY: as the observer. With an interval, the timer stays valid after it fires.
        let timer = unsafe { CFRunLoopTimerCreate(null, never, NEVER, 0, 0, fire, null) };
        let timer = Owned(NonNull::new(timer)?);
        // SAFETY: no preconditions.
        let main = unsafe { CFRunLoopGetMain() };
        // SAFETY: the framework sets its constants before any code of ours runs.
        let modes = unsafe { kCFRunLoopCommonModes };
        // SAFETY: the run loop, the source and the mode are live.
        unsafe { CFRunLoopAddSource(main, source.0.as_ptr(), modes) };
        // SAFETY: as above.
        unsafe { CFRunLoopAddObserver(main, observer.0.as_ptr(), modes) };
        // SAFETY: as above.
        unsafe { CFRunLoopAddTimer(main, timer.0.as_ptr(), modes) };
        let target = Arc::new(WakeTarget::default());
        target.lock().source = Some(Source(source.0));
        Some(Self {
            source,
            observer,
            timer,
            target,
        })
    }

    pub(super) fn target(&self) -> &Arc<WakeTarget> {
        &self.target
    }

    /// Sets the timer off after `wait`, or never.
    pub(super) fn fire_after(&self, wait: Option<Duration>) {
        // SAFETY: no preconditions.
        let now = unsafe { CFAbsoluteTimeGetCurrent() };
        let wait = wait.map_or(NEVER, |wait| wait.as_secs_f64());
        // SAFETY: the timer is live and valid.
        unsafe { CFRunLoopTimerSetNextFireDate(self.timer.0.as_ptr(), now + wait) };
    }
}

impl Drop for RunLoop {
    fn drop(&mut self) {
        self.target.lock().source = None;
        // SAFETY: a live source, which the run loop drops.
        unsafe { CFRunLoopSourceInvalidate(self.source.0.as_ptr()) };
        // SAFETY: as above.
        unsafe { CFRunLoopObserverInvalidate(self.observer.0.as_ptr()) };
        // SAFETY: as above.
        unsafe { CFRunLoopTimerInvalidate(self.timer.0.as_ptr()) };
    }
}
