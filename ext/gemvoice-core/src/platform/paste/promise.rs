//! AppKit calls a provider only when a reader asks for the promised type.
//! Keep it alive on the delivery worker until the board is settled.
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
use core_foundation::string::CFString;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardItemDataProvider, NSPasteboardType, NSPasteboardTypeString,
};
use objc2_foundation::{NSArray, NSObject, NSString};

use super::board;

struct Request {
    text: String,
    read: SyncSender<()>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "GemVoicePasteProvider"]
    #[ivars = Request]
    struct Provider;

    unsafe impl NSObjectProtocol for Provider {}

    unsafe impl NSPasteboardItemDataProvider for Provider {
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide(&self, _board: Option<&NSPasteboard>, item: &NSPasteboardItem, kind: &NSPasteboardType) {
            let request = self.ivars();
            if item.setString_forType(&NSString::from_str(&request.text), kind) {
                let _ = request.read.try_send(());
            }
        }
    }
);

pub(super) struct Offer {
    _provider: Retained<Provider>,
    #[cfg(test)]
    item: Retained<NSPasteboardItem>,
    read: Receiver<()>,
}

pub(super) fn available() -> bool {
    // SAFETY: the default mode is an immutable process-lifetime CFString.
    let default = unsafe { CFString::wrap_under_get_rule(kCFRunLoopDefaultMode) };
    CFRunLoop::get_main().current_mode().is_some_and(|mode| default == mode.as_str())
}

pub(super) fn offer_lazily(board: &NSPasteboard, text: &str, expected: isize) -> Option<(isize, Offer)> {
    let (tx, read) = sync_channel(1);
    let allocated = Provider::alloc().set_ivars(Request { text: text.to_owned(), read: tx });
    // SAFETY: NSObject's designated initializer, after initializing the ivars.
    let provider: Retained<Provider> = unsafe { msg_send![super(allocated), init] };
    let item = board::new_item(true)?;
    // SAFETY: immutable AppKit constant.
    let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]);
    if !item.setDataProvider_forTypes(ProtocolObject::from_ref(&*provider), &types) {
        return None;
    }
    let offer = Offer {
        _provider: provider,
        read,
        #[cfg(test)]
        item: item.clone(),
    };
    let mark = board::publish(board, item, expected)?;
    Some((mark, offer))
}

impl Offer {
    pub fn read(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if self.read.try_recv().is_ok() {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !available() {
                return false;
            }
            if self.read.recv_timeout(left.min(Duration::from_millis(40))).is_ok() {
                return true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovering_default_mode_restores_every_flavor_after_provider_read() {
        use super::super::{Focus, Pending, Preparation, RESTORE, private_board_guard};

        let _guard = private_board_guard();
        let board = NSPasteboard::pasteboardWithUniqueName();
        let original = vec![
            ("public.utf8-plain-text".into(), b"original".to_vec()),
            ("org.gemvoice.test.binary".into(), vec![0, 255, 1]),
        ];
        assert!(board::restore(&board, board::Snapshot::Items(vec![original.clone()]), board.changeCount()));
        let mut preparation = Preparation::default();
        preparation.delivery(true, || false, || Focus::Unknown);
        assert_eq!(preparation.focus, Some(Focus::Unknown));
        let before = board.changeCount();
        let saved = board::snapshot(&board).unwrap();
        let delivery = preparation.delivery(true, || true, || panic!("redundant AX probe"));
        let (mark, offer) = delivery.publish(&board, "sample", before).unwrap();
        let offer = offer.expect("default mode must allow a lazy offer despite unknown focus");
        let generation = RESTORE.lock().unwrap().publish(before, mark, Some(saved));
        assert!(offer.read.try_recv().is_err());
        // SAFETY: immutable AppKit constant. Drive the real provider on the test worker.
        let kind = unsafe { NSPasteboardTypeString };
        offer._provider.pasteboard_item_provideDataForType(Some(&board), &offer.item, kind);
        assert_eq!(offer.item.stringForType(kind).unwrap().to_string(), "sample");
        Pending { generation, offer: Some(offer) }.finish(&board, "sample", true);
        let board::Snapshot::Items(restored) = board::snapshot(&board).unwrap() else { panic!("empty restore") };
        // AppKit can synthesize additional flavors for text.
        assert_eq!(restored.len(), 1);
        assert!(original.iter().all(|entry| restored[0].contains(entry)));
        board.clearContents();
    }

    #[test]
    fn private_board_provider_signals_only_after_supplying_text() {
        let _guard = super::super::private_board_guard();
        let board = NSPasteboard::pasteboardWithUniqueName();
        let (_, offer) = offer_lazily(&board, "sample", board.changeCount()).unwrap();
        assert!(offer.read.try_recv().is_err());
        // The test harness runs on a worker, not an AppKit main loop.
        // Invoke the actual Objective-C callback instead of forcing a
        // synchronous main-thread promise request from the worker.
        let kind = unsafe { NSPasteboardTypeString };
        offer._provider.pasteboard_item_provideDataForType(Some(&board), &offer.item, kind);
        assert_eq!(offer.item.stringForType(kind).unwrap().to_string(), "sample");
        assert!(offer.read());
        board.clearContents();
    }
}
