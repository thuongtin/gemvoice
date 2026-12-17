//! Each observer owns its MTA and UIA references. No COM pointer crosses threads.
use super::{
    context,
    watch::{MAX_VALUE_CHARS, Sample},
};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern, IUIAutomationTextPattern2,
    IUIAutomationTextRange, IUIAutomationValuePattern, TextPatternRangeEndpoint_End as END,
    TextPatternRangeEndpoint_Start as START, TextUnit_Character, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_TextPattern2Id, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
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
                || !super::plain_password(field.CurrentIsPassword().ok().map(|v| v.as_bool()))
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
    // SAFETY: collapse onto the selection start, then extend only backwards.
    // Never guess the caret from a ValuePattern or include text after it.
    let value = unsafe {
        range.MoveEndpointByRange(END, &range, START).ok()?;
        range.MoveEndpointByUnit(START, TextUnit_Character, -(context::BEFORE_CHARS as i32)).ok()?;
        if !active() || !target.same() || !active() {
            return None;
        }
        range.GetText((2 * context::BEFORE_CHARS + 1) as i32).ok()?
    };
    if !active() || value.len() > 2 * context::BEFORE_CHARS || !target.same() {
        return None;
    }
    context::before_caret(&String::from_utf16(&value).ok()?, value.len())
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
