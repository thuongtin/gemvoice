//! AppKit calls a provider only when a reader asks for the promised type.
//! Keep it alive on the delivery worker until the board is settled.
use std::sync::{Arc, Mutex};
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
    lifecycle: Arc<Mutex<Lifecycle>>,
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
            let started = Instant::now();
            if item.setString_forType(&NSString::from_str(&request.text), kind) {
                request.lifecycle.lock().unwrap().rendered(started, Instant::now());
            }
        }
    }
);

pub(super) struct Offer {
    _provider: Retained<Provider>,
    #[cfg(test)]
    item: Retained<NSPasteboardItem>,
    lifecycle: Arc<Mutex<Lifecycle>>,
}

pub(super) fn available() -> bool {
    // SAFETY: the default mode is an immutable process-lifetime CFString.
    let default = unsafe { CFString::wrap_under_get_rule(kCFRunLoopDefaultMode) };
    CFRunLoop::get_main().current_mode().is_some_and(|mode| default == mode.as_str())
}

pub(super) fn offer_lazily(board: &NSPasteboard, text: &str, expected: isize) -> Option<(isize, Offer)> {
    let lifecycle = Arc::new(Mutex::new(Lifecycle::published(Instant::now())));
    let allocated = Provider::alloc().set_ivars(Request { text: text.to_owned(), lifecycle: lifecycle.clone() });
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
        lifecycle,
        #[cfg(test)]
        item: item.clone(),
    };
    let mark = board::publish(board, item, expected)?;
    Some((mark, offer))
}

// A render starting before the chord completed is ambiguous: AppKit can
// cache it and never request the string again. It is not a paste receipt.
struct Lifecycle {
    generation: Option<u64>,
    published: Instant,
    post_started: Option<Instant>,
    post_completed: Option<Instant>,
    first_request: Option<Instant>,
    text_rendered: Option<Instant>,
    lost_ownership: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Read {
    None,
    Ambiguous,
    AfterPost,
    Lost,
}

impl Read {
    fn settled(&self, elapsed: Duration, retention: Duration, default_mode: impl FnOnce() -> bool) -> bool {
        match self {
            Self::Lost | Self::AfterPost => true,
            Self::Ambiguous => elapsed >= retention,
            Self::None => elapsed >= Duration::from_secs(2) || !default_mode(),
        }
    }
}

impl Lifecycle {
    fn published(now: Instant) -> Self {
        Self {
            generation: None,
            published: now,
            post_started: None,
            post_completed: None,
            first_request: None,
            text_rendered: None,
            lost_ownership: None,
        }
    }

    fn rendered(&mut self, started: Instant, finished: Instant) {
        self.first_request = Some(self.first_request.map_or(started, |first| first.min(started)));
        self.text_rendered = Some(self.text_rendered.map_or(finished, |last| last.max(finished)));
    }

    fn read(&self, generation: u64) -> Read {
        if self.generation != Some(generation) || self.lost_ownership.is_some() {
            return Read::Lost;
        }
        match (self.first_request, self.post_completed) {
            (Some(first), Some(post)) if first > post => Read::AfterPost,
            (Some(_), _) => Read::Ambiguous,
            _ => Read::None,
        }
    }
}

impl Offer {
    pub fn bind(&self, generation: u64) {
        self.lifecycle.lock().unwrap().generation = Some(generation);
    }

    pub fn post_started(&self) {
        let mut phase = self.lifecycle.lock().unwrap();
        phase.post_started = Some(Instant::now().max(phase.published));
    }

    pub fn post_completed(&self) {
        let mut phase = self.lifecycle.lock().unwrap();
        phase.post_completed = phase.post_started.map(|start| Instant::now().max(start));
    }

    pub fn read(&self, generation: u64, mark: isize, board: &NSPasteboard, retention: Duration) -> Read {
        let start = Instant::now();
        loop {
            let owned = board.changeCount() == mark;
            let now = Instant::now();
            let mut phase = self.lifecycle.lock().unwrap();
            if !owned {
                phase.lost_ownership.get_or_insert(now);
            }
            let read = phase.read(generation);
            drop(phase);
            if read.settled(start.elapsed(), retention, available) {
                return read;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn menu_mode_does_not_cut_short_retention_for_already_rendered_text() {
        let retention = Duration::from_millis(900);
        assert!(Read::None.settled(Duration::ZERO, retention, || false));
        assert!(!Read::Ambiguous.settled(Duration::from_millis(100), retention, || false));
        assert!(Read::Ambiguous.settled(retention, retention, || false));
        assert!(Read::Lost.settled(Duration::ZERO, retention, || true));
    }

    proptest! {
        #[test]
        fn first_render_controls_retention(reads in proptest::collection::vec(0..20u64, 0..20),
            posted: bool, lost: bool, other_generation: bool) {
            let start = Instant::now();
            let at = |ms| start + Duration::from_millis(ms);
            let mut phase = Lifecycle::published(start);
            phase.generation = Some(3);
            phase.post_started = posted.then(|| at(5));
            phase.post_completed = posted.then(|| at(9));
            for &read in &reads {
                phase.rendered(at(read), at(read + 10));
            }
            phase.lost_ownership = lost.then(|| at(40));
            let expected = match reads.iter().min() {
                _ if other_generation || lost => Read::Lost,
                None => Read::None,
                Some(first) if posted && *first > 9 => Read::AfterPost,
                Some(_) => Read::Ambiguous,
            };
            prop_assert_eq!(phase.read(if other_generation { 4 } else { 3 }), expected);
        }
    }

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
        assert!(offer.lifecycle.lock().unwrap().text_rendered.is_none());
        offer.bind(generation);
        offer.post_started();
        offer.post_completed();
        // SAFETY: immutable AppKit constant. Drive the real provider on the test worker.
        let kind = unsafe { NSPasteboardTypeString };
        offer._provider.pasteboard_item_provideDataForType(Some(&board), &offer.item, kind);
        assert_eq!(offer.item.stringForType(kind).unwrap().to_string(), "sample");
        Pending { generation, mark, retention: Duration::ZERO, offer: Some(offer) }.finish(&board, "sample", true);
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
        assert!(offer.lifecycle.lock().unwrap().text_rendered.is_none());
        // The test harness runs on a worker, not an AppKit main loop.
        // Invoke the actual Objective-C callback instead of forcing a
        // synchronous main-thread promise request from the worker.
        let kind = unsafe { NSPasteboardTypeString };
        offer._provider.pasteboard_item_provideDataForType(Some(&board), &offer.item, kind);
        assert_eq!(offer.item.stringForType(kind).unwrap().to_string(), "sample");
        assert!(offer.lifecycle.lock().unwrap().text_rendered.is_some());
        board.clearContents();
    }
}
