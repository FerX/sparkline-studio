//! Native application-quit admission.
//!
//! macOS application termination is not a root-window close request. This module adds
//! AppKit's asynchronous termination handshake to Winit's active application delegate and
//! exposes only a typed signal to the application. The Objective-C callback never reads
//! artwork and never performs file or machine I/O.

use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuitOrigin {
    Viewport,
    NativeApplication,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseCompletion {
    CloseViewport,
    ApproveNativeApplication,
}

pub(crate) fn completion_for(origin: QuitOrigin) -> CloseCompletion {
    match origin {
        QuitOrigin::Viewport => CloseCompletion::CloseViewport,
        QuitOrigin::NativeApplication => CloseCompletion::ApproveNativeApplication,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseBlocker {
    MaterialIo,
    ProjectIo,
    Machine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseDecision {
    Refuse(CloseBlocker),
    ReviewDirty,
    BeginRecoveryShutdown,
    Finish,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CloseConditions {
    pub material_io: bool,
    pub project_io: bool,
    pub machine: bool,
    pub dirty: bool,
    pub recovery_ready: bool,
}

pub(crate) fn decide_close(conditions: CloseConditions) -> CloseDecision {
    if conditions.material_io {
        CloseDecision::Refuse(CloseBlocker::MaterialIo)
    } else if conditions.project_io {
        CloseDecision::Refuse(CloseBlocker::ProjectIo)
    } else if conditions.machine {
        CloseDecision::Refuse(CloseBlocker::Machine)
    } else if conditions.dirty {
        CloseDecision::ReviewDirty
    } else if !conditions.recovery_ready {
        CloseDecision::BeginRecoveryShutdown
    } else {
        CloseDecision::Finish
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuitIntegrationError(String);

impl std::fmt::Display for QuitIntegrationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for QuitIntegrationError {}

#[cfg(target_os = "macos")]
mod platform {
    use super::QuitIntegrationError;
    use eframe::egui;
    use objc2::{
        ffi,
        rc::Retained,
        runtime::{AnyObject, Sel},
        sel,
    };
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
    use objc2_foundation::MainThreadMarker;
    use std::{
        ffi::CStr,
        sync::{
            atomic::{AtomicBool, AtomicU8, Ordering},
            Mutex, OnceLock,
        },
    };

    const IDLE: u8 = 0;
    const REQUESTED: u8 = 1;
    const REVIEWING: u8 = 2;
    const APPROVING: u8 = 3;
    const INACTIVE: u8 = 4;
    const WINIT_DELEGATE: &str = "WinitApplicationDelegate";

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    static STATE: AtomicU8 = AtomicU8::new(INACTIVE);
    static CONTEXT: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();

    unsafe extern "C" fn application_should_terminate(
        _delegate: *mut AnyObject,
        _selector: Sel,
        _application: *mut NSApplication,
    ) -> NSApplicationTerminateReply {
        match STATE.load(Ordering::Acquire) {
            APPROVING | INACTIVE => return NSApplicationTerminateReply::NSTerminateNow,
            REQUESTED | REVIEWING => {}
            IDLE => {
                let _ =
                    STATE.compare_exchange(IDLE, REQUESTED, Ordering::AcqRel, Ordering::Acquire);
            }
            _ => return NSApplicationTerminateReply::NSTerminateCancel,
        }
        if let Some(context) = CONTEXT
            .get()
            .and_then(|slot| slot.lock().ok())
            .and_then(|slot| slot.clone())
        {
            context.request_repaint_of(egui::ViewportId::ROOT);
        }
        NSApplicationTerminateReply::NSTerminateLater
    }

    pub(super) fn install(context: &egui::Context) -> Result<(), QuitIntegrationError> {
        let context_slot = CONTEXT.get_or_init(|| Mutex::new(None));
        *context_slot
            .lock()
            .map_err(|_| QuitIntegrationError("native quit context lock is poisoned".into()))? =
            Some(context.clone());

        if INSTALLED.load(Ordering::Acquire) {
            STATE.store(IDLE, Ordering::Release);
            return Ok(());
        }

        let main_thread = MainThreadMarker::new().ok_or_else(|| {
            QuitIntegrationError(
                "native quit integration must be installed on the main thread".into(),
            )
        })?;
        let application = NSApplication::sharedApplication(main_thread);
        let delegate = unsafe { application.delegate() }.ok_or_else(|| {
            QuitIntegrationError("Winit did not install an application delegate".into())
        })?;
        let delegate_ptr = Retained::as_ptr(&delegate)
            .cast_mut()
            .cast::<ffi::objc_object>();
        let class = unsafe { ffi::object_getClass(delegate_ptr) };
        if class.is_null() {
            return Err(QuitIntegrationError(
                "the Winit application delegate has no Objective-C class".into(),
            ));
        }
        let class_name = unsafe { CStr::from_ptr(ffi::class_getName(class)) }
            .to_str()
            .map_err(|_| QuitIntegrationError("the application delegate name is invalid".into()))?;
        if class_name != WINIT_DELEGATE {
            return Err(QuitIntegrationError(format!(
                "unsupported application delegate '{class_name}'"
            )));
        }

        let selector = sel!(applicationShouldTerminate:);
        if !unsafe { ffi::class_getInstanceMethod(class, selector.as_ptr()) }.is_null() {
            return Err(QuitIntegrationError(
                "Winit already implements applicationShouldTerminate:".into(),
            ));
        }
        let implementation: unsafe extern "C" fn() = unsafe {
            std::mem::transmute::<
                unsafe extern "C" fn(
                    *mut AnyObject,
                    Sel,
                    *mut NSApplication,
                ) -> NSApplicationTerminateReply,
                unsafe extern "C" fn(),
            >(application_should_terminate)
        };
        let added = unsafe {
            ffi::class_addMethod(
                class.cast_mut(),
                selector.as_ptr(),
                Some(implementation),
                c"Q@:@".as_ptr(),
            )
        };
        if !objc2::runtime::Bool::from_raw(added).as_bool() {
            return Err(QuitIntegrationError(
                "failed to install applicationShouldTerminate:".into(),
            ));
        }
        INSTALLED.store(true, Ordering::Release);
        STATE.store(IDLE, Ordering::Release);
        Ok(())
    }

    pub(super) fn take_request() -> bool {
        STATE
            .compare_exchange(REQUESTED, REVIEWING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn approve() {
        if !matches!(
            STATE.swap(APPROVING, Ordering::AcqRel),
            REQUESTED | REVIEWING
        ) {
            return;
        }
        if let Some(main_thread) = MainThreadMarker::new() {
            let application = NSApplication::sharedApplication(main_thread);
            unsafe { application.replyToApplicationShouldTerminate(true) };
        }
    }

    pub(super) fn cancel() {
        if !matches!(STATE.swap(IDLE, Ordering::AcqRel), REQUESTED | REVIEWING) {
            return;
        }
        if let Some(main_thread) = MainThreadMarker::new() {
            let application = NSApplication::sharedApplication(main_thread);
            unsafe { application.replyToApplicationShouldTerminate(false) };
        }
    }

    pub(super) fn unregister() {
        STATE.store(INACTIVE, Ordering::Release);
        if let Some(slot) = CONTEXT.get() {
            if let Ok(mut slot) = slot.lock() {
                *slot = None;
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::QuitIntegrationError;
    use eframe::egui;

    pub(super) fn install(_context: &egui::Context) -> Result<(), QuitIntegrationError> {
        Ok(())
    }

    pub(super) fn take_request() -> bool {
        false
    }

    pub(super) fn approve() {}

    pub(super) fn cancel() {}

    pub(super) fn unregister() {}
}

pub(crate) fn install(context: &egui::Context) -> Result<(), QuitIntegrationError> {
    platform::install(context)
}

pub(crate) fn take_request() -> bool {
    platform::take_request()
}

pub(crate) fn approve() {
    platform::approve();
}

pub(crate) fn cancel() {
    platform::cancel();
}

pub(crate) fn unregister() {
    platform::unregister();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_admission_preserves_safety_priority() {
        let base = CloseConditions::default();
        assert_eq!(
            decide_close(CloseConditions {
                material_io: true,
                project_io: true,
                machine: true,
                dirty: true,
                ..base
            }),
            CloseDecision::Refuse(CloseBlocker::MaterialIo)
        );
        assert_eq!(
            decide_close(CloseConditions {
                project_io: true,
                machine: true,
                dirty: true,
                ..base
            }),
            CloseDecision::Refuse(CloseBlocker::ProjectIo)
        );
        assert_eq!(
            decide_close(CloseConditions {
                machine: true,
                dirty: true,
                ..base
            }),
            CloseDecision::Refuse(CloseBlocker::Machine)
        );
        assert_eq!(
            decide_close(CloseConditions {
                dirty: true,
                ..base
            }),
            CloseDecision::ReviewDirty
        );
    }

    #[test]
    fn clean_close_waits_for_recovery_then_finishes() {
        assert_eq!(
            decide_close(CloseConditions::default()),
            CloseDecision::BeginRecoveryShutdown
        );
        assert_eq!(
            decide_close(CloseConditions {
                recovery_ready: true,
                ..Default::default()
            }),
            CloseDecision::Finish
        );
    }

    #[test]
    fn completion_keeps_viewport_and_native_replies_separate() {
        assert_eq!(
            completion_for(QuitOrigin::Viewport),
            CloseCompletion::CloseViewport
        );
        assert_eq!(
            completion_for(QuitOrigin::NativeApplication),
            CloseCompletion::ApproveNativeApplication
        );
    }
}
