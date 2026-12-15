//! Resolve Command+V on the main queue, where Carbon's keyboard input
//! source APIs are safe. Never block a paste indefinitely on a busy menu.
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;

use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::string::CFStringRef;
use objc2::MainThreadMarker;

use crate::hotkey::KEY_V;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> CFTypeRef;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, property: CFStringRef) -> CFDataRef;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        capacity: usize,
        length: *mut usize,
        chars: *mut u16,
    ) -> i32;
}

unsafe extern "C" {
    static _dispatch_main_q: u8;
    fn dispatch_async_f(queue: *const u8, context: *mut c_void, work: extern "C" fn(*mut c_void));
}

struct Layout {
    keyboard: u32,
    bytes: Vec<u8>,
    code: Option<u16>,
}

static CACHE: Mutex<Option<Layout>> = Mutex::new(None);

fn translate(raw: CFTypeRef) -> Option<u16> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: raw is a copied TIS reference. The layout property is a
    // borrowed CFData kept alive across all calls to UCKeyTranslate.
    unsafe {
        let source = CFType::wrap_under_create_rule(raw);
        let data = TISGetInputSourceProperty(source.as_CFTypeRef(), kTISPropertyUnicodeKeyLayoutData);
        if data.is_null() {
            return None;
        }
        let data = CFData::wrap_under_get_rule(data);
        let keyboard = u32::from(LMGetKbdType());
        let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = cache.as_ref()
            && previous.keyboard == keyboard
            && previous.bytes == data.bytes()
        {
            return previous.code;
        }
        let code = (0..128).find(|&key| {
            let mut buffer = [0u16; 8];
            let mut length = 0;
            let mut dead = 0;
            // Key down, cmdKey >> 8, kUCKeyTranslateNoDeadKeysMask.
            let status = UCKeyTranslate(
                data.bytes().as_ptr(),
                key,
                0,
                1,
                keyboard,
                1,
                &mut dead,
                buffer.len(),
                &mut length,
                buffer.as_mut_ptr(),
            );
            status == 0 && length == 1 && matches!(buffer[0], 0x56 | 0x76)
        });
        *cache = Some(Layout { keyboard, bytes: data.bytes().to_vec(), code });
        code
    }
}

fn current(_: MainThreadMarker) -> u16 {
    // SAFETY: both Copy calls are made on the main thread.
    unsafe {
        translate(TISCopyCurrentKeyboardLayoutInputSource())
            .or_else(|| translate(TISCopyCurrentASCIICapableKeyboardLayoutInputSource()))
            .unwrap_or(KEY_V)
    }
}

extern "C" fn resolve(context: *mut c_void) {
    // SAFETY: dispatched exactly once with the boxed sender below.
    let tx = unsafe { Box::from_raw(context.cast::<SyncSender<u16>>()) };
    if let Some(main) = MainThreadMarker::new() {
        let _ = tx.try_send(current(main));
    }
}

pub(super) fn key_code() -> u16 {
    if let Some(main) = MainThreadMarker::new() {
        return current(main);
    }
    let (tx, rx) = sync_channel::<u16>(1);
    // SAFETY: the system main queue outlives our callback. The sender is
    // owned by the callback even if the receiver times out.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(Box::new(tx)).cast(), resolve) };
    rx.recv_timeout(Duration::from_millis(150)).unwrap_or(KEY_V)
}
