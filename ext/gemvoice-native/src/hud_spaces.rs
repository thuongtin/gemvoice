//! Best-effort membership for the existing non-activating HUD panel.
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{ClassType, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::{NSWindow, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification};
use objc2_foundation::{NSArray, NSDictionary, NSNotification, NSNumber, NSString};

type Array = NSArray<AnyObject>;
const RTLD_DEFAULT: *mut c_void = -2isize as _;
const ALL_SPACES_MASK: u32 = 7;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

struct Cgs {
    connection: unsafe extern "C" fn() -> i32,
    displays: unsafe extern "C" fn(i32) -> *mut AnyObject,
    membership: unsafe extern "C" fn(i32, u32, *const Array) -> *mut AnyObject,
    add: unsafe extern "C" fn(i32, *const Array, *const Array),
}

impl Cgs {
    fn load() -> Option<Self> {
        let symbol = |name: &CStr| {
            // SAFETY: RTLD_DEFAULT is Darwin's global scope and name is NUL terminated.
            let ptr = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
            (!ptr.is_null()).then_some(ptr)
        };
        // SAFETY: these names have the CGS signatures declared above.
        unsafe {
            Some(Self {
                connection: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(symbol(
                    c"CGSMainConnectionID",
                )?),
                displays: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(i32) -> *mut AnyObject>(symbol(
                    c"CGSCopyManagedDisplaySpaces",
                )?),
                membership: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(i32, u32, *const Array) -> *mut AnyObject,
                >(symbol(c"CGSCopySpacesForWindows")?),
                add: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(i32, *const Array, *const Array)>(symbol(
                    c"CGSAddWindowsToSpaces",
                )?),
            })
        }
    }
}

fn missing_spaces(all: impl IntoIterator<Item = u64>, member: impl IntoIterator<Item = u64>) -> Vec<u64> {
    let all: BTreeSet<_> = all.into_iter().filter(|id| *id != 0).collect();
    let member: BTreeSet<_> = member.into_iter().collect();
    all.difference(&member).copied().collect()
}

fn topology(displays: &Array) -> Option<Vec<u64>> {
    let spaces_key = NSString::from_str("Spaces");
    let id_key = NSString::from_str("id64");
    let mut result = Vec::new();
    for display in displays.iter() {
        let display = display.downcast::<NSDictionary>().ok()?;
        let spaces = display.objectForKey(&**spaces_key)?.downcast::<Array>().ok()?;
        for space in spaces.iter() {
            let space = space.downcast::<NSDictionary>().ok()?;
            let id = space.objectForKey(&**id_key)?.downcast::<NSNumber>().ok()?;
            result.push(id.unsignedLongLongValue());
        }
    }
    Some(result)
}

pub(super) fn rejoin_all(panel: &NSWindow) -> Option<()> {
    static API: OnceLock<Option<Cgs>> = OnceLock::new();
    let api = API
        .get_or_init(|| {
            let api = Cgs::load();
            if api.is_none() {
                gemvoice_core::debug_log::event("hud.spaces_unavailable", Default::default());
            }
            api
        })
        .as_ref()?;
    let window = u32::try_from(panel.windowNumber()).ok().filter(|id| *id != 0)?;
    let windows = Array::from_retained_slice(&[NSNumber::numberWithUnsignedLongLong(window.into())
        .into_super()
        .into_super()
        .into_super()]);
    // SAFETY: connection is process-local, windows contains one owned panel ID,
    // Copy results are retained bridgeable objects, and all arrays stay live.
    let (connection, displays, member) = unsafe {
        let connection = (api.connection)();
        if connection <= 0 {
            return None;
        }
        let displays = Retained::from_raw((api.displays)(connection))?.downcast::<Array>().ok()?;
        let member =
            Retained::from_raw((api.membership)(connection, ALL_SPACES_MASK, &*windows))?.downcast::<Array>().ok()?;
        (connection, displays, member)
    };
    let member = member
        .iter()
        .map(|id| Some(id.downcast::<NSNumber>().ok()?.unsignedLongLongValue()))
        .collect::<Option<Vec<_>>>()?;
    let missing = missing_spaces(topology(&displays)?, member);
    if !missing.is_empty() {
        let ids: Vec<_> = missing
            .into_iter()
            .map(|id| NSNumber::numberWithUnsignedLongLong(id).into_super().into_super().into_super())
            .collect();
        let spaces = Array::from_retained_slice(&ids);
        // SAFETY: both arrays are live and contain only current CGS IDs.
        unsafe { (api.add)(connection, &*windows, &*spaces) };
    }
    Some(())
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "GemVoiceActiveSpaceObserver"]
    struct SpaceObserver;

    impl SpaceObserver {
        #[unsafe(method(gemVoiceActiveSpaceChanged:))]
        fn changed(&self, _notification: &NSNotification) {
            if let Some(mtm) = MainThreadMarker::new() {
                super::hud::active_space_changed(mtm);
            }
        }
    }
);

pub(super) fn observe(_mtm: MainThreadMarker) {
    thread_local! {
        static OBSERVER: OnceCell<Retained<SpaceObserver>> = const { OnceCell::new() };
    }
    OBSERVER.with(|observer| {
        observer.get_or_init(|| {
            // SAFETY: NSObject initialization; the observer stays retained on the
            // main thread and its selector accepts one notification argument.
            unsafe {
                let observer: Retained<SpaceObserver> = msg_send![SpaceObserver::class(), new];
                NSWorkspace::sharedWorkspace().notificationCenter().addObserver_selector_name_object(
                    &observer,
                    sel!(gemVoiceActiveSpaceChanged:),
                    Some(NSWorkspaceActiveSpaceDidChangeNotification),
                    None,
                );
                observer
            }
        });
    });
}

#[cfg(test)]
#[test]
fn missing_spaces_are_deduplicated_across_displays_without_removing_membership() {
    assert_eq!(missing_spaces([42, 2, 0, 42, 98], [2, 99]), [42, 98]);
    assert!(missing_spaces([2, 42], [2, 42]).is_empty());
    assert!(missing_spaces([], [42]).is_empty());
}
