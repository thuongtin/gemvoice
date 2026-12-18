//! Each observer owns its MTA and UIA references. No COM pointer crosses threads.
use super::{
    context,
    watch::{MAX_VALUE_CHARS, Sample},
};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern, IUIAutomationTextPattern2,
    IUIAutomationTextRange, IUIAutomationValuePattern, TextPatternRangeEndpoint_End as END,
    TextPatternRangeEndpoint_Start as START, TextUnit_Character, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_IsPasswordPropertyId, UIA_TextPattern2Id, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HWND, SetLastError};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ES_PASSWORD, GWL_STYLE, GetWindowLongPtrW, GetWindowThreadProcessId,
};

static UIA_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

fn foreground() -> Option<u32> {
    let target = crate::platform::focus::capture()?;
    (!target.pinned && target.pid > 0).then_some(target.pid)
}

pub(super) fn front() -> Option<(u32, String)> {
    let pid = foreground()?;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: path has len writable units. Close our handle before any return.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
    }
    let path = String::from_utf16(&path[..len as usize]).ok()?;
    Some((pid, path.rsplit('\\').next()?.to_owned()))
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balance exactly one successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() }
    }
}
// Do not coerce VT_UNKNOWN (NotSupported), VT_EMPTY, an integer, or a
// by-reference value to false. The owned VARIANT clears itself on drop.
fn explicit_password(value: &VARIANT) -> Option<i16> {
    if value.vt() != VT_BOOL {
        return None;
    }
    // SAFETY: the exact discriminant identifies the inline VARIANT_BOOL.
    Some(unsafe { value.Anonymous.Anonymous.Anonymous.boolVal.0 })
}

fn plain_window(hwnd: HWND, pid: u32) -> bool {
    // A virtual UIA child need not have an HWND.
    if hwnd.is_null() {
        return true;
    }
    let mut owner = 0;
    // SAFETY: Win32 validates the handle. The out pointer is writable;
    // clear last-error to distinguish a valid zero style from failure.
    unsafe {
        if GetWindowThreadProcessId(hwnd, &mut owner) == 0 || owner != pid {
            return false;
        }
        SetLastError(0);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        (style != 0 || GetLastError() == 0) && style & ES_PASSWORD as isize == 0
    }
}

fn plain_control(field: &IUIAutomationElement, pid: u32) -> Option<()> {
    // SAFETY: this element stays in the observer's MTA. Check security
    // metadata before requesting names or any pattern that exposes text.
    unsafe {
        let property = field.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true).ok()?;
        if !super::password_metadata_allows(
            field.CurrentIsPassword().ok().map(|v| v.as_bool()),
            explicit_password(&property),
        ) || !plain_window(field.CurrentNativeWindowHandle().ok()?.0, pid)
        {
            return None;
        }
        for label in [
            field.CurrentAutomationId().ok()?,
            field.CurrentClassName().ok()?,
            field.CurrentLocalizedControlType().ok()?,
            field.CurrentName().ok()?,
            field.CurrentHelpText().ok()?,
            field.CurrentAriaRole().ok()?,
            field.CurrentAriaProperties().ok()?,
        ] {
            if label.len() > 4096 || super::sensitive_label(&String::from_utf16(&label).ok()?) {
                return None;
            }
        }
    }
    Some(())
}

struct Automation {
    api: IUIAutomation2,
    _apartment: Apartment,
}
impl Automation {
    fn new() -> Option<Self> {
        if UIA_UNAVAILABLE.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: called only on dedicated observer threads. Drop releases
        // interface pointers before uninitializing COM, including on failure.
        let result = (|| unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            let apartment = Apartment;
            let api: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
            api.SetTransactionTimeout(2000).ok()?;
            Some(Self { api, _apartment: apartment })
        })();
        if result.is_none() {
            UIA_UNAVAILABLE.store(true, Ordering::Release);
        }
        result
    }
    fn focused(&self, pid: u32) -> Option<IUIAutomationElement> {
        // SAFETY: all calls use the same initialized MTA and live interfaces.
        unsafe {
            let field = self.api.GetFocusedElement().ok()?;
            if field.CurrentProcessId().ok()? != pid as i32
                || !field.CurrentHasKeyboardFocus().ok()?.as_bool()
                || ![UIA_EditControlTypeId, UIA_DocumentControlTypeId].contains(&field.CurrentControlType().ok()?)
                || plain_control(&field, pid).is_none()
            {
                return None;
            }
            Some(field)
        }
    }
}

fn selection(field: &IUIAutomationElement) -> Option<IUIAutomationTextRange> {
    // SAFETY: field and patterns are local to this MTA. Reject multiple selections.
    unsafe {
        if let Ok(text) = field.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            && let Ok(ranges) = text.GetSelection()
        {
            if ranges.Length().ok()? != 1 {
                return None;
            }
            return ranges.GetElement(0).ok();
        }
        let text = field.GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id).ok()?;
        let mut active = windows_core::BOOL::default();
        let range = text.GetCaretRange(&mut active).ok()?;
        active.as_bool().then_some(range)
    }
}

pub(super) fn context(pid: u32, active: &impl Fn() -> bool) -> Option<String> {
    let target = Target::bind(pid)?;
    if !active() {
        return None;
    }
    let range = selection(&target.field)?;
    let valid = || active() && target.same() && active();
    // SAFETY: both ranges use the same focused, vetted TextPattern target.
    // Only the prefix is returned; lookahead is bounded to classify its edge.
    let (value, clipped, split) = unsafe {
        range.MoveEndpointByRange(END, &range, START).ok()?;
        let lookahead = range.Clone().ok()?;
        if !valid() {
            return None;
        }
        let split = match lookahead.MoveEndpointByUnit(END, TextUnit_Character, 1).ok()? {
            0 => false,
            1 => {
                if !valid() {
                    return None;
                }
                let mut after = String::from_utf16(&lookahead.GetText(4).ok()?).ok()?;
                if after.is_empty() || !valid() {
                    return None;
                }
                // Only a dot needs one more character to distinguish a
                // filename extension from a sentence-ending period.
                if after == "." {
                    match lookahead.MoveEndpointByUnit(END, TextUnit_Character, 1).ok()? {
                        0 => {}
                        1 => {
                            if !valid() {
                                return None;
                            }
                            let extended = String::from_utf16(&lookahead.GetText(4).ok()?).ok()?;
                            if !extended.starts_with('.') || extended == "." {
                                return None;
                            }
                            after = extended;
                        }
                        _ => return None,
                    }
                }
                context::continues_token(&after)
            }
            _ => return None,
        };
        if !valid() {
            return None;
        }
        let limit = context::BEFORE_CHARS as i32;
        let moved = range.MoveEndpointByUnit(START, TextUnit_Character, -limit).ok()?;
        if !valid() {
            return None;
        }
        (range.GetText((2 * context::BEFORE_CHARS + 1) as i32).ok()?, moved == -limit, split)
    };
    if value.len() > 2 * context::BEFORE_CHARS || !valid() {
        return None;
    }
    let value = String::from_utf16(&value).ok()?;
    let prefix = if clipped { context::after_first_token(&value)? } else { &value };
    context::tail(if split { context::strip_trailing_fragment(prefix) } else { prefix })
}

fn bounded_value(field: &IUIAutomationElement) -> Option<String> {
    // SAFETY: the caller rechecks identity and password status before each read.
    // Prefer bounded TextPattern. ValuePattern has no range API; refuse oversized
    // BSTRs before converting, never treat a truncated document as complete.
    unsafe {
        let raw = if let Ok(text) = field.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
            text.DocumentRange().ok()?.GetText((2 * MAX_VALUE_CHARS + 1) as i32).ok()?
        } else {
            let value = field.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
            if value.CurrentIsReadOnly().ok()?.as_bool() {
                return None;
            }
            value.CurrentValue().ok()?
        };
        if raw.len() > 2 * MAX_VALUE_CHARS {
            return None;
        }
        let value = String::from_utf16(&raw).ok()?;
        (value.chars().nth(MAX_VALUE_CHARS).is_none()).then_some(value)
    }
}

pub(super) struct Target {
    field: IUIAutomationElement,
    automation: Automation,
    pid: u32,
}
impl Target {
    pub(super) fn bind(pid: u32) -> Option<Self> {
        if foreground() != Some(pid) {
            return None;
        }
        let automation = Automation::new()?;
        let field = automation.focused(pid)?;
        Some(Self { field, automation, pid })
    }
    fn same(&self) -> bool {
        if foreground() != Some(self.pid) {
            return false;
        }
        let Some(field) = self.automation.focused(self.pid) else { return false };
        // SAFETY: both elements belong to this MTA.
        unsafe { self.automation.api.CompareElements(&self.field, &field).is_ok_and(|v| v.as_bool()) }
    }
    pub(super) fn sample(&self) -> Sample {
        if foreground().is_none() {
            return Sample::Away;
        }
        if !self.same() {
            return Sample::Stop;
        }
        bounded_value(&self.field).map_or(Sample::Miss, Sample::Value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_inline_boolean_false_is_accepted() {
        assert_eq!(explicit_password(&VARIANT::default()), None);
        assert_eq!(explicit_password(&VARIANT::from(0i32)), None);
        assert_eq!(explicit_password(&VARIANT::from(true)), Some(-1));
        assert_eq!(explicit_password(&VARIANT::from(false)), Some(0));
    }
}
