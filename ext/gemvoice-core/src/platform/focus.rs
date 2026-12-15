//! Whether the focused UI element takes text, read through Accessibility.
//! Smart paste uses it to decide if it may put the old clipboard back: when
//! the target is not known to be a text field, the transcript stays on the
//! clipboard so it can still be pasted by hand.

use std::ffi::c_void;

use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::string::{CFString, CFStringRef};
use serde::Serialize;

/// What the focused element is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    /// A text field, text area or another element whose text can be set.
    Editable,
    /// An element that does not take text (a button, a list, a window).
    NotEditable,
    /// Accessibility gave no answer (no focused element, an app without
    /// Accessibility support, or no permission).
    Unknown,
}

type AxElement = *const c_void;

/// `kAXErrorSuccess`.
const AX_SUCCESS: i32 = 0;

/// Roles that take typed text, also when their value is not settable.
const TEXT_ROLES: &[&str] = &["AXTextField", "AXTextArea", "AXComboBox"];

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> AxElement;
    fn AXUIElementCreateApplication(pid: i32) -> AxElement;
    fn AXUIElementCopyAttributeValue(element: AxElement, attribute: CFStringRef, value: *mut CFTypeRef) -> i32;
    fn AXUIElementIsAttributeSettable(element: AxElement, attribute: CFStringRef, settable: *mut u8) -> i32;
    fn AXUIElementSetMessagingTimeout(element: AxElement, seconds: f32) -> i32;
}

/// The default Accessibility messaging timeout is 6 s per call, which an
/// unresponsive app could spend on every attribute read before a paste.
const AX_TIMEOUT_SECS: f32 = 0.5;

/// Reads `attribute` of `element`; `None` when it has no value.
fn copy_attribute(element: AxElement, attribute: &str) -> Option<CFType> {
    query_attribute(element, attribute).ok()
}

fn query_attribute(element: AxElement, attribute: &str) -> Result<CFType, i32> {
    let name = CFString::new(attribute);
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: `element` is a live AXUIElement, `name` outlives the call and
    // `value` is a valid out pointer.
    let error = unsafe { AXUIElementCopyAttributeValue(element, name.as_concrete_TypeRef(), &mut value) };
    // SAFETY: on success the value follows the Create rule: we own it.
    (error == AX_SUCCESS && !value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) }).ok_or(error)
}

fn settable(element: AxElement, attribute: &str) -> bool {
    let name = CFString::new(attribute);
    let mut flag = 0u8;
    // SAFETY: as in `copy_attribute`; `flag` is a valid out pointer.
    let error = unsafe { AXUIElementIsAttributeSettable(element, name.as_concrete_TypeRef(), &mut flag) };
    error == AX_SUCCESS && flag != 0
}

/// Classifies the focused element of the frontmost app.
pub fn focused() -> Focus {
    // SAFETY: no arguments; returns a new reference (Create rule) or null.
    let system = unsafe { AXUIElementCreateSystemWide() };
    if system.is_null() {
        return Focus::Unknown;
    }
    // SAFETY: `system` is the live system-wide element; on it the timeout is process-wide.
    unsafe { AXUIElementSetMessagingTimeout(system, AX_TIMEOUT_SECS) };
    // SAFETY: we own `system`; the wrapper releases it.
    let system = unsafe { CFType::wrap_under_create_rule(system) };
    let Some(element) = copy_attribute(system.as_CFTypeRef(), "AXFocusedUIElement") else {
        return Focus::Unknown;
    };
    let element = element.as_CFTypeRef();
    let role = copy_attribute(element, "AXRole").and_then(|r| r.downcast::<CFString>()).map(|r| r.to_string());
    let text_role = role.as_deref().is_some_and(|r| TEXT_ROLES.contains(&r));
    // Do not ask an editor for its entire AXValue when its role
    // already answers the question.
    if text_role {
        return Focus::Editable;
    }
    // A settable AXValue alone is not text: sliders and scroll areas have
    // one too. It counts only when the value is a string.
    let text_value = settable(element, "AXValue")
        && copy_attribute(element, "AXValue").is_some_and(|v| v.downcast::<CFString>().is_some());
    if text_value || settable(element, "AXSelectedTextRange") { Focus::Editable } else { Focus::NotEditable }
}

/// System-wide focus is insufficient here: multiple remote sessions can
/// share one process. Keep actual AX references on this delivery thread.
/// CFType's PartialEq uses CFEqual rather than pointer equality.
#[derive(PartialEq)]
pub(super) struct TypingTarget {
    pid: i32,
    window: CFType,
    element: Option<CFType>,
}

impl TypingTarget {
    pub(super) fn capture(pid: i32) -> Option<Self> {
        if pid <= 0 {
            return None;
        }
        // SAFETY: a positive process identifier; the Create reference is
        // adopted once and remains valid across the attribute reads.
        let app = unsafe { AXUIElementCreateApplication(pid) };
        if app.is_null() {
            return None;
        }
        let app = unsafe { CFType::wrap_under_create_rule(app) };
        // SAFETY: the owned application element is live.
        unsafe { AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), AX_TIMEOUT_SECS) };
        let window = copy_attribute(app.as_CFTypeRef(), "AXFocusedWindow")?;
        let element = match query_attribute(app.as_CFTypeRef(), "AXFocusedUIElement") {
            Ok(value) => Some(value),
            // AttributeUnsupported and NoValue are normal for a remote
            // canvas. A timeout or a stale element is not evidence of that.
            Err(-25205 | -25212) => None,
            Err(_) => return None,
        };
        Some(Self { pid, window, element })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_bound_to_the_same_window_and_optional_element() {
        let id = |s: &str| CFString::new(s).as_CFType();
        let target =
            |pid, window, element: Option<&str>| TypingTarget { pid, window: id(window), element: element.map(id) };
        let original = target(2, "one", Some("field"));
        assert!(original == target(2, "one", Some("field")));
        assert!(original != target(3, "one", Some("field")));
        assert!(original != target(2, "two", Some("field")));
        assert!(original != target(2, "one", Some("other")));
        assert!(original != target(2, "one", None));
        assert!(target(2, "one", None) == target(2, "one", None));
    }
}
