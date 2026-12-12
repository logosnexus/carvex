//! Cooperative SIGINT/Ctrl-C state for one scan (H-28, H-60).
//!
//! The state is process-global only through the installed handler; each scan
//! owns its `Interrupt` and a completed scan drops the handler target.

use anyhow::{bail, Context, Result};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Weak};

#[derive(Debug, Default)]
struct InterruptInner {
    requested: AtomicBool,
    signals: AtomicU8,
    force: AtomicBool,
}

/// Cooperative SIGINT/Ctrl-C state for one scan (H-28, H-60).
///
/// The first signal latches `requested`; every scanner stage polls it and
/// stops taking new work. A second signal latches `force` and returns from the
/// handler without exiting, so the normal unwind still finishes the current
/// output, removes its temporary files and writes the partial report; the CLI
/// then exits 130 (Q24). No process-wide state is shared between scans.
#[derive(Debug, Clone, Default)]
pub struct Interrupt {
    inner: Arc<InterruptInner>,
}

impl Interrupt {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn request(&self) {
        let previous = self.inner.signals.fetch_add(1, Ordering::SeqCst);
        self.inner.requested.store(true, Ordering::SeqCst);
        if previous >= 1 {
            self.inner.force.store(true, Ordering::SeqCst);
        }
    }

    /// Method.
    pub fn requested(&self) -> bool {
        self.inner.requested.load(Ordering::SeqCst)
    }

    /// H-60: the operator sent a second SIGINT and asked to stop now. The main
    /// thread finishes the report and cleanup, then exits 130.
    pub fn forced(&self) -> bool {
        self.inner.force.load(Ordering::SeqCst)
    }
}

/// H-60: the handler forwards to the latest scan only. A completed scan drops
/// its `Interrupt`, the weak target stops upgrading and a later signal is
/// ignored instead of stopping the next scan.
static INTERRUPT_TARGET: Mutex<Option<Weak<InterruptInner>>> = Mutex::new(None);
static HANDLER_INSTALLED: Mutex<bool> = Mutex::new(false);

pub(crate) fn dispatch_interrupt() {
    let target = INTERRUPT_TARGET
        .lock()
        .ok()
        .and_then(|target| target.as_ref().and_then(Weak::upgrade));
    if let Some(inner) = target {
        Interrupt { inner }.request();
    }
}

/// Install the process-wide interrupt handler and return this run's state.
///
/// The OS handler is registered once; every call installs a fresh state and
/// makes it the handler's only target. Library users therefore never share a
/// flag, and a signal aimed at one scan cannot stop a later one (H-60).
pub fn install_interrupt_handler() -> Result<Interrupt> {
    let interrupt = Interrupt::new();
    let Ok(mut target) = INTERRUPT_TARGET.lock() else {
        bail!("cannot install interrupt handler: target state is poisoned")
    };
    *target = Some(Arc::downgrade(&interrupt.inner));
    drop(target);
    let Ok(mut installed) = HANDLER_INSTALLED.lock() else {
        bail!("cannot install interrupt handler: handler state is poisoned")
    };
    if !*installed {
        ctrlc::set_handler(dispatch_interrupt).context("cannot install SIGINT/Ctrl-C handler")?;
        *installed = true;
    }
    Ok(interrupt)
}
