//! Whether the focused UI element takes text, read through UI Automation.
//! Smart paste uses it to decide if it may put the old clipboard back: when
//! the target is not known to be a text field, the transcript stays on the
//! clipboard so it can still be pasted by hand.

use serde::Serialize;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern, UIA_ComboBoxControlTypeId,
    UIA_EditControlTypeId, UIA_ValuePatternId,
};

use super::win::Com;

/// What the focused element is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    /// A text field, text area or another element whose text can be set.
    Editable,
    /// An element that does not take text (a button, a list, a page).
    NotEditable,
    /// UI Automation gave no answer (no focused element, or an app that
    /// does not answer).
    Unknown,
}

fn focused_element() -> windows::core::Result<IUIAutomationElement> {
    // SAFETY: plain COM activation of the system UI Automation client.
    let automation: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
    // SAFETY: a method call on a live interface.
    unsafe { automation.GetFocusedElement() }
}

/// Whether the element's value can be set as text.
fn writable_value(element: &IUIAutomationElement) -> bool {
    // SAFETY: method calls on a live interface.
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|pattern| pattern.CurrentIsReadOnly())
            .is_ok_and(|read_only| !read_only.as_bool())
    }
}

/// Classifies the focused element of the foreground app. Edit fields count,
/// and so does any element with a writable text value (editable combo
/// boxes, rich text views). A document or a page without one does not:
/// a web page that only shows text must not get the old clipboard back.
pub fn focused() -> Focus {
    let _com = Com::init();
    let Ok(element) = focused_element() else {
        return Focus::Unknown;
    };
    // SAFETY: a method call on a live interface.
    let Ok(kind) = (unsafe { element.CurrentControlType() }) else {
        return Focus::Unknown;
    };
    let text_kind = kind == UIA_EditControlTypeId || (kind == UIA_ComboBoxControlTypeId && writable_value(&element));
    if text_kind || writable_value(&element) { Focus::Editable } else { Focus::NotEditable }
}
