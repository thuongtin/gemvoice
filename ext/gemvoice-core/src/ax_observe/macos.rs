//! All AX objects stay on their observer thread. No system-wide timeout.
use super::{
    context,
    watch::{MAX_VALUE_CHARS, Sample},
};
use core_foundation::base::{CFRange, CFType, CFTypeID, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};
use objc2_app_kit::NSWorkspace;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: CFTypeRef, key: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(element: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> i32;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut CFRange) -> u8;
}

pub(super) fn front() -> Option<(u32, String)> {
    objc2::rc::autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        // SAFETY: NSRunningApplication returns a signed pid_t.
        let pid: i32 = unsafe { objc2::msg_send![&*app, processIdentifier] };
        (pid > 0).then_some((pid as u32, app.bundleIdentifier()?.to_string()))
    })
}

struct Element(CFType);
impl Element {
    fn checked(raw: CFType, pid: u32) -> Option<Self> {
        let mut owner = 0;
        // SAFETY: the type is checked first, the owner pointer is writable.
        unsafe {
            if raw.type_of() != AXUIElementGetTypeID()
                || AXUIElementSetMessagingTimeout(raw.as_CFTypeRef(), 0.25) != 0
                || AXUIElementGetPid(raw.as_CFTypeRef(), &mut owner) != 0
                || owner != pid as i32
            {
                return None;
            }
        }
        Some(Self(raw))
    }
    fn attribute(&self, key: &str) -> Option<CFType> {
        let key = CFString::new(key);
        let mut out = std::ptr::null();
        // SAFETY: the checked element and name outlive the copy. Adopt its +1 reference once.
        unsafe {
            let code = AXUIElementCopyAttributeValue(self.0.as_CFTypeRef(), key.as_concrete_TypeRef(), &mut out);
            (code == 0 && !out.is_null()).then(|| CFType::wrap_under_create_rule(out))
        }
    }
    fn text(&self, key: &str, limit: usize) -> Option<String> {
        let s = self.attribute(key)?.downcast::<CFString>()?;
        if s.char_len() as usize > limit * 2 {
            return None;
        }
        let value = s.to_string();
        (value.chars().nth(limit).is_none()).then_some(value)
    }
    fn safe(&self) -> bool {
        super::plain_role(self.text("AXRole", 64).as_deref(), self.text("AXSubrole", 64).as_deref())
    }
    fn caret(&self) -> Option<usize> {
        let value = self.attribute("AXSelectedTextRange")?;
        let mut range = CFRange { location: 0, length: 0 };
        // SAFETY: AXValueGetValue writes a CFRange only for kAXValueCFRangeType (4).
        unsafe {
            if value.type_of() != AXValueGetTypeID() || AXValueGetValue(value.as_CFTypeRef(), 4, &mut range) == 0 {
                return None;
            }
        }
        usize::try_from(range.location).ok()
    }
    fn manual(&self, on: bool) -> bool {
        let key = CFString::new("AXManualAccessibility");
        let value = CFBoolean::from(on);
        // SAFETY: all references remain live through this call.
        unsafe {
            AXUIElementSetAttributeValue(self.0.as_CFTypeRef(), key.as_concrete_TypeRef(), value.as_CFTypeRef()) == 0
        }
    }
}

struct App {
    element: Element,
    pid: u32,
    restore: bool,
}
impl Drop for App {
    fn drop(&mut self) {
        if self.restore {
            self.element.manual(false);
        }
    }
}
impl App {
    fn open(pid: u32) -> Option<Self> {
        // SAFETY: front() returned a positive pid. Adopt the new reference unless null.
        let raw = unsafe { AXUIElementCreateApplication(pid as i32) };
        if raw.is_null() {
            return None;
        }
        let element = Element::checked(unsafe { CFType::wrap_under_create_rule(raw) }, pid)?;
        Some(Self { element, pid, restore: false })
    }
    fn focus(&self) -> Option<Element> {
        Element::checked(self.element.attribute("AXFocusedUIElement")?, self.pid)
    }
}

pub(super) fn context(pid: u32, active: &impl Fn() -> bool) -> Option<String> {
    let app = App::open(pid)?;
    let field = app.focus()?;
    if !field.safe() {
        return None;
    }
    let offset = field.caret()?;
    if offset == 0 || !active() || front()?.0 != pid || !field.safe() || !active() {
        return None;
    }
    let value = field.text("AXValue", context::MAX_SOURCE_CHARS)?;
    if !active() || front()?.0 != pid || field.0 != app.focus()?.0 || !field.safe() || offset != field.caret()? {
        return None;
    }
    context::before_caret(&value, offset)
}

pub(super) struct Target {
    app: App,
    field: Element,
}
impl Target {
    pub(super) fn bind(pid: u32) -> Option<Self> {
        let (current, id) = front()?;
        if current != pid {
            return None;
        }
        let mut app = App::open(pid)?;
        let mut focus = app.focus();
        // Never take ownership of a pre-existing accessibility setting or
        // write to a provider whose previous state we could not establish.
        if focus.is_none()
            && chromium(&id)
            && let Some(old) = app.element.attribute("AXManualAccessibility")?.downcast::<CFBoolean>()
            && !bool::from(old)
        {
            app.restore = true;
            if !app.element.manual(true) {
                return None;
            }
            focus = app.focus();
        }
        let field = focus?;
        field.safe().then_some(Self { app, field })
    }
    pub(super) fn sample(&self) -> Sample {
        if front().map(|f| f.0) != Some(self.app.pid) {
            return Sample::Away;
        }
        let Some(now) = self.app.focus() else { return Sample::Miss };
        if now.0 != self.field.0 || !now.safe() {
            return Sample::Stop;
        }
        now.text("AXValue", MAX_VALUE_CHARS).map_or(Sample::Miss, Sample::Value)
    }
}

fn chromium(id: &str) -> bool {
    let name = id.to_lowercase();
    [
        "com.google.chrome",
        "org.chromium.chromium",
        "com.microsoft.edgemac",
        "com.brave.browser",
        "com.microsoft.vscode",
        "com.tinyspeck.slackmacgap",
        "com.hnc.discord",
        "notion.id",
        "md.obsidian",
        "com.todesktop.230313mzl4w4u92",
        "com.github.electron",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}
