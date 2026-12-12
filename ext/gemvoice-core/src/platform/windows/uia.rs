//! The focused element as UI Automation sees it, so two fields drawn inside
//! one window (a browser page, an app that renders its own controls) count
//! as different targets. Only an identity is kept: a hash of the element's
//! runtime id, never its name, value or text.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, UIA_EditControlTypeId, UIA_ValueIsReadOnlyPropertyId,
};
use windows::core::Interface;

/// How long a call into a slow or hung app may take before it is given up.
const TIMEOUT_MS: u32 = 500;

thread_local! {
    static AUTOMATION: RefCell<Option<IUIAutomation>> = const { RefCell::new(None) };
}

fn automation() -> Option<IUIAutomation> {
    AUTOMATION.with(|slot| {
        if slot.borrow().is_none() {
            // SAFETY: joining the MTA is allowed repeatedly on a thread; the
            // client object is created in process and kept for this thread.
            let created = unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
            };
            if let Some(a) = &created
                && let Ok(a2) = a.cast::<IUIAutomation2>()
            {
                // SAFETY: plain setters on a live interface.
                unsafe {
                    let _ = a2.SetConnectionTimeout(TIMEOUT_MS);
                    let _ = a2.SetTransactionTimeout(TIMEOUT_MS);
                }
            }
            *slot.borrow_mut() = created;
        }
        slot.borrow().clone()
    })
}

/// A stable hash of runtime id parts.
pub fn identity(parts: &[i32]) -> u64 {
    let mut hasher = DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}

/// The identity of the element that has the keyboard focus now, or `None`
/// when UI Automation cannot tell.
pub fn focused_element() -> Option<u64> {
    let automation = automation()?;
    // SAFETY: COM calls on live interfaces; the runtime id array is read
    // within its bounds and destroyed once read.
    unsafe {
        let element = automation.GetFocusedElement().ok()?;
        let array = element.GetRuntimeId().ok()?;
        if array.is_null() {
            return None;
        }
        let (low, high) = (SafeArrayGetLBound(array, 1).ok()?, SafeArrayGetUBound(array, 1).ok()?);
        let mut parts = Vec::new();
        for i in low..=high {
            let mut value = 0i32;
            if SafeArrayGetElement(array, &i, (&mut value as *mut i32).cast()).is_ok() {
                parts.push(value);
            }
        }
        let _ = SafeArrayDestroy(array);
        (!parts.is_empty()).then(|| identity(&parts))
    }
}

/// Whether the focused element is the root element of the window `control`
/// itself rather than an element inside it: what Chromium hands out before
/// its accessibility tree exists, a placeholder that may still turn into the
/// real field. False when UI Automation cannot tell.
pub fn focused_is_root(control: isize) -> bool {
    let Some(automation) = automation() else { return false };
    // SAFETY: COM calls on live interfaces; `control` is only passed on.
    unsafe {
        let (Ok(focused), Ok(root)) =
            (automation.GetFocusedElement(), automation.ElementFromHandle(HWND(control as *mut _)))
        else {
            return false;
        };
        automation.CompareElements(&focused, &root).is_ok_and(|same| same.as_bool())
    }
}

/// Whether the focused element is an edit field that says its value is
/// read-only (`<input readonly>`, say). Only edit controls count: Chromium
/// reports a `contenteditable` element's value as read-only although it
/// takes typing and pasting. Unknown counts as writable: the window-class
/// checks and the identity check still apply.
pub fn focused_read_only() -> bool {
    let Some(automation) = automation() else { return false };
    // SAFETY: COM calls on live interfaces; the VARIANT is dropped by Rust.
    unsafe {
        let Ok(element) = automation.GetFocusedElement() else { return false };
        let edit = element.CurrentControlType().is_ok_and(|t| read_only_counts(t.0));
        edit && element
            .GetCurrentPropertyValue(UIA_ValueIsReadOnlyPropertyId)
            .ok()
            .and_then(|v| bool::try_from(&v).ok())
            .unwrap_or(false)
    }
}

/// Whether a read-only value of an element of this control type means no typing.
pub fn read_only_counts(control_type: i32) -> bool {
    control_type == UIA_EditControlTypeId.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_differ_by_element() {
        assert_eq!(identity(&[42, 7, 1]), identity(&[42, 7, 1]));
        assert_ne!(identity(&[42, 7, 1]), identity(&[42, 7, 2]));
    }

    #[test]
    fn only_edit_controls_report_read_only() {
        use windows::Win32::UI::Accessibility::{UIA_DocumentControlTypeId, UIA_GroupControlTypeId};
        assert!(read_only_counts(UIA_EditControlTypeId.0));
        assert!(!read_only_counts(UIA_GroupControlTypeId.0), "a contenteditable div");
        assert!(!read_only_counts(UIA_DocumentControlTypeId.0));
    }

    #[test]
    fn the_focused_element_reads_without_panicking() {
        // A test runner may have no focused element; only the call is checked.
        let _ = focused_element();
    }

    #[test]
    fn a_window_that_does_not_exist_is_not_a_placeholder() {
        assert!(!focused_is_root(0), "no root element to compare with");
    }
}
