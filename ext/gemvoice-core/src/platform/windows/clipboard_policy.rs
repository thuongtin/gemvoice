//! The pure rules of the clipboard insertion on Windows: which clipboard
//! formats can be saved and put back exactly, and when a saved clipboard
//! may be restored after a paste. Nothing here touches Windows.
//!
//! The restore rules follow Hex's (MIT, `src/paste/clipboard_restore.rs`):
//! every paste has a generation, a newer paste supersedes an older restore,
//! and a restore happens only while the clipboard still holds GemVoice's own
//! paste (its sequence number). A newer paste that finds the previous
//! transcript still on the clipboard carries the previous original over, so
//! the user's clipboard, not a transcript, comes back in the end.

use serde::Serialize;

/// Standard clipboard formats (`CF_*`).
pub mod cf {
    pub const BITMAP: u32 = 2;
    pub const METAFILEPICT: u32 = 3;
    pub const DIB: u32 = 8;
    pub const PALETTE: u32 = 9;
    pub const ENHMETAFILE: u32 = 14;
    pub const DIBV5: u32 = 17;
    pub const OWNERDISPLAY: u32 = 0x0080;
    pub const DSPBITMAP: u32 = 0x0082;
    pub const DSPMETAFILEPICT: u32 = 0x0083;
    pub const DSPENHMETAFILE: u32 = 0x008E;
    pub const PRIVATE_FIRST: u32 = 0x0200;
    pub const GDIOBJ_LAST: u32 = 0x03FF;
}

/// How one format on the clipboard is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Save {
    /// Its data is a global memory block: copied byte for byte.
    Global,
    /// An enhanced metafile handle: copied through its bits.
    EnhMetafile,
    /// Windows makes it again from another saved format (a bitmap from a
    /// DIB, a metafile picture from an enhanced metafile): not saved.
    Synthesized,
    /// A marker OLE adds to a clipboard set through `OleSetClipboard`
    /// ("DataObject", "Ole Private Data"): it points at the source app's live
    /// data object, so it is not saved; the clipboard comes back as a plain
    /// one with every real format, which OLE readers wrap again.
    OleMarker,
}

/// The names of OLE's own clipboard markers.
const OLE_MARKERS: [&str; 2] = ["DataObject", "Ole Private Data"];

/// Whether a registered format name is one of OLE's markers.
pub fn ole_marker(name: &str) -> bool {
    OLE_MARKERS.contains(&name)
}

/// Plans the save of the formats on the clipboard, in their order. `Err`
/// names the first format that cannot be put back exactly (a GDI handle
/// with no format it is made from, owner-drawn or private handles): the
/// caller then leaves the clipboard alone.
pub fn plan(formats: &[u32], marker: impl Fn(u32) -> bool) -> Result<Vec<(u32, Save)>, u32> {
    let has = |f: u32| formats.contains(&f);
    let dib = has(cf::DIB) || has(cf::DIBV5);
    formats
        .iter()
        .map(|&format| {
            let save = match format {
                f if f >= 0xC000 && marker(f) => Save::OleMarker,
                cf::BITMAP | cf::PALETTE if dib => Save::Synthesized,
                cf::METAFILEPICT if has(cf::ENHMETAFILE) => Save::Synthesized,
                cf::ENHMETAFILE => Save::EnhMetafile,
                cf::BITMAP | cf::PALETTE | cf::METAFILEPICT => return Err(format),
                cf::OWNERDISPLAY | cf::DSPBITMAP | cf::DSPMETAFILEPICT | cf::DSPENHMETAFILE => return Err(format),
                f if (cf::PRIVATE_FIRST..=cf::GDIOBJ_LAST).contains(&f) => return Err(format),
                _ => Save::Global,
            };
            Ok((format, save))
        })
        .collect()
}

/// What a restore timer finds when it wakes.
#[derive(Debug, PartialEq, Eq)]
pub enum Due<S> {
    /// A newer paste took over (it carries the original on, or restores it).
    Superseded,
    /// Another app wrote the clipboard after GemVoice's paste: it stays.
    ChangedExternally,
    /// The clipboard still held GemVoice's paste; what putting it back did.
    Restore(S),
}

/// What one attempt to put the user's clipboard back did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PutBack {
    Restored,
    /// The clipboard changed inside the session: the newer content stays.
    Changed,
    /// The clipboard stayed open in another app: the original is kept for later.
    Busy,
}

/// The pending restore of the app's pastes, shared by every delivery.
#[derive(Debug)]
pub struct Restorer<S> {
    generation: u64,
    /// The user's clipboard and the sequence number of the paste that replaced it.
    pending: Option<(S, u32)>,
}

impl<S> Default for Restorer<S> {
    fn default() -> Self {
        Restorer { generation: 0, pending: None }
    }
}

impl<S> Restorer<S> {
    pub const fn new() -> Self {
        Restorer { generation: 0, pending: None }
    }

    /// A paste begins while the clipboard has sequence number `now`. Any
    /// pending restore is cancelled; when the clipboard still holds that
    /// paste, its original is handed over for this paste to keep.
    pub fn begin(&mut self, now: u32) -> (u64, Option<S>) {
        self.generation = self.generation.wrapping_add(1);
        let carried = self.pending.take().and_then(|(original, ours)| (ours == now).then_some(original));
        (self.generation, carried)
    }

    /// The paste of `generation` put its text on the clipboard (sequence
    /// number `ours`) and sent the paste keys: `original` comes back later.
    /// False when a newer paste began meanwhile (then it is dropped).
    pub fn commit(&mut self, generation: u64, original: S, ours: u32) -> bool {
        let current = generation == self.generation;
        if current {
            self.pending = Some((original, ours));
        }
        current
    }

    /// The restore timer of `generation` woke while the clipboard has
    /// sequence number `now`: `put` puts the original back while it is
    /// still held here (the caller keeps this restorer locked), so a busy
    /// clipboard keeps it pending and a paste that begins meanwhile still
    /// carries it on instead of saving a transcript as the user's clipboard.
    pub fn due_with(&mut self, generation: u64, now: u32, put: impl FnOnce(&S) -> PutBack) -> Due<PutBack> {
        if generation != self.generation {
            return Due::Superseded;
        }
        let Some((original, ours)) = self.pending.as_ref() else {
            return Due::Superseded;
        };
        if *ours != now {
            self.pending = None;
            return Due::ChangedExternally;
        }
        let result = put(original);
        if result != PutBack::Busy {
            self.pending = None;
        }
        Due::Restore(result)
    }
}

/// The keys that paste into a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    ControlV,
    /// Windows Terminal pastes on Ctrl+Shift+V whatever the shell inside
    /// binds to Ctrl+V.
    ControlShiftV,
}

/// Window classes that paste on Ctrl+Shift+V: Windows Terminal. The classic
/// console host (`ConsoleWindowClass`) is not one: it pastes on Ctrl+V and
/// hands Ctrl+Shift+V to the program as ^V (seen with cmd, PowerShell with
/// and without PSReadLine).
const TERMINAL_CLASSES: [&str; 1] = ["CASCADIA_HOSTING_WINDOW_CLASS"];

/// The executables of the Remote Desktop clients.
const REMOTE_DESKTOP: [&str; 2] = ["mstsc", "msrdc"];

/// The paste keys for a target whose foreground window has class `window`
/// and whose focused control has class `focus`.
pub fn shortcut(window: &str, focus: &str) -> Shortcut {
    let terminal = |class: &str| TERMINAL_CLASSES.iter().any(|t| t.eq_ignore_ascii_case(class));
    if terminal(window) || terminal(focus) { Shortcut::ControlShiftV } else { Shortcut::ControlV }
}

/// Whether the target process (its executable's file stem) is a Remote
/// Desktop client, which forwards the clipboard to the remote side slowly.
pub fn remote_desktop(stem: &str) -> bool {
    REMOTE_DESKTOP.iter().any(|r| r.eq_ignore_ascii_case(stem))
}

/// How long to wait before the paste keys and before the restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub before_keys: std::time::Duration,
    pub before_restore: std::time::Duration,
}

/// Hex's timings: a remote session gets its clipboard 400 ms before the
/// keys and keeps it 3 s; a local app gets 500 ms to read it.
pub fn timing(remote: bool) -> Timing {
    use std::time::Duration;
    if remote {
        Timing { before_keys: Duration::from_millis(400), before_restore: Duration::from_secs(3) }
    } else {
        Timing { before_keys: Duration::ZERO, before_restore: Duration::from_millis(500) }
    }
}

/// The virtual keys of a paste chord, in order, as (key, down). A Control
/// the user holds is left alone (releasing it would make Windows believe it
/// is up while the finger is still on it); Shift goes inside Control.
pub fn chord(shortcut: Shortcut, control_held: bool) -> Vec<(u16, bool)> {
    const CONTROL: u16 = 0x11;
    const SHIFT: u16 = 0x10;
    const V: u16 = 0x56;
    let shift = shortcut == Shortcut::ControlShiftV;
    let mut keys = Vec::with_capacity(6);
    if !control_held {
        keys.push((CONTROL, true));
    }
    if shift {
        keys.push((SHIFT, true));
    }
    keys.push((V, true));
    keys.push((V, false));
    if shift {
        keys.push((SHIFT, false));
    }
    if !control_held {
        keys.push((CONTROL, false));
    }
    keys
}

/// After `SendInput` took only the first `sent` keys of `keys`: the key-ups
/// that release what was pressed and not yet released, so no key stays
/// down; and whether the V press went out (the target may have pasted).
pub fn after_partial_send(keys: &[(u16, bool)], sent: usize) -> (Vec<u16>, bool) {
    let sent = &keys[..sent.min(keys.len())];
    let mut held: Vec<u16> = Vec::new();
    for &(key, down) in sent {
        if down {
            held.push(key);
        } else {
            held.retain(|&k| k != key);
        }
    }
    held.reverse();
    let pasted = sent.iter().any(|&(key, down)| key == 0x56 && down);
    (held, pasted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const UNICODE: u32 = 13;
    const HTML: u32 = 0xC0F0;

    #[test]
    fn text_html_files_and_private_formats_are_saved_byte_for_byte() {
        let formats = [UNICODE, HTML, 15, 1, 16, 7, 0xC123];
        let plan = plan(&formats, |_| false).unwrap();
        assert!(plan.iter().all(|(_, s)| *s == Save::Global));
        assert_eq!(plan.iter().map(|(f, _)| *f).collect::<Vec<_>>(), formats);
    }

    #[test]
    fn bitmaps_ride_on_their_dib_and_metafiles_on_their_enhanced_form() {
        let dib = plan(&[cf::DIB, cf::BITMAP, cf::PALETTE, cf::DIBV5], |_| false).unwrap();
        assert_eq!(
            dib,
            [
                (cf::DIB, Save::Global),
                (cf::BITMAP, Save::Synthesized),
                (cf::PALETTE, Save::Synthesized),
                (cf::DIBV5, Save::Global)
            ]
        );
        let meta = plan(&[cf::ENHMETAFILE, cf::METAFILEPICT], |_| false).unwrap();
        assert_eq!(meta, [(cf::ENHMETAFILE, Save::EnhMetafile), (cf::METAFILEPICT, Save::Synthesized)]);
    }

    #[test]
    fn oles_markers_are_left_out_and_the_real_formats_kept() {
        const DATA_OBJECT: u32 = 0xC009;
        const OLE_PRIVATE: u32 = 0xC013;
        let formats = [DATA_OBJECT, UNICODE, OLE_PRIVATE, 16, 1, 7];
        let plan = plan(&formats, |f| f == DATA_OBJECT || f == OLE_PRIVATE).unwrap();
        assert_eq!(plan[0], (DATA_OBJECT, Save::OleMarker));
        assert_eq!(plan[2], (OLE_PRIVATE, Save::OleMarker));
        assert!(plan.iter().filter(|(_, s)| *s == Save::Global).count() == 4);
        assert!(ole_marker("DataObject") && ole_marker("Ole Private Data") && !ole_marker("HTML Format"));
        assert_eq!(super::plan(&[13], |_| true), Ok(vec![(13, Save::Global)]), "only registered formats are markers");
    }

    #[test]
    fn handles_that_cannot_come_back_refuse_the_whole_clipboard() {
        assert_eq!(plan(&[UNICODE, cf::BITMAP], |_| false), Err(cf::BITMAP), "a bare bitmap handle");
        assert_eq!(plan(&[cf::METAFILEPICT], |_| false), Err(cf::METAFILEPICT));
        assert_eq!(plan(&[UNICODE, cf::OWNERDISPLAY], |_| false), Err(cf::OWNERDISPLAY));
        assert_eq!(plan(&[UNICODE, 0x0205], |_| false), Err(0x0205), "private handle");
        assert_eq!(plan(&[0x0301], |_| false), Err(0x0301), "GDI object");
        assert_eq!(plan(&[], |_| false), Ok(vec![]), "an empty clipboard saves as empty");
    }

    /// One restore attempt that succeeds, reporting what it put back.
    fn due<S: Clone>(r: &mut Restorer<S>, generation: u64, now: u32) -> Due<S> {
        let mut put = None;
        match r.due_with(generation, now, |s| {
            put = Some(s.clone());
            PutBack::Restored
        }) {
            Due::Restore(_) => Due::Restore(put.unwrap()),
            Due::Superseded => Due::Superseded,
            Due::ChangedExternally => Due::ChangedExternally,
        }
    }

    #[test]
    fn a_busy_clipboard_keeps_the_original_for_the_next_paste() {
        let mut r = Restorer::new();
        let (g, _) = r.begin(10);
        assert!(r.commit(g, "user", 12));
        assert_eq!(r.due_with(g, 12, |_| PutBack::Busy), Due::Restore(PutBack::Busy));
        let (_, carried) = r.begin(12);
        assert_eq!(carried, Some("user"), "a paste in the gap carries the original, not the transcript");
    }

    #[test]
    fn a_restore_happens_only_while_our_paste_is_on_the_clipboard() {
        let mut r = Restorer::new();
        let (g, carried) = r.begin(10);
        assert_eq!(carried, None::<&str>);
        assert!(r.commit(g, "user", 12));
        assert_eq!(due(&mut r, g, 12), Due::Restore("user"));
        assert_eq!(due(&mut r, g, 12), Due::Superseded, "restored once");

        let (g, _) = r.begin(20);
        assert!(r.commit(g, "user", 22));
        assert_eq!(due(&mut r, g, 23), Due::ChangedExternally, "another app copied: theirs stays");
    }

    #[test]
    fn a_newer_paste_cancels_the_restore_and_keeps_the_users_clipboard() {
        let mut r = Restorer::new();
        let (first, _) = r.begin(10);
        assert!(r.commit(first, "user", 12));
        // The second paste starts while the first transcript is still on the clipboard.
        let (second, carried) = r.begin(12);
        assert_eq!(carried, Some("user"), "the original, not the first transcript");
        assert_eq!(due(&mut r, first, 12), Due::Superseded);
        assert!(r.commit(second, carried.unwrap(), 14));
        assert_eq!(due(&mut r, second, 14), Due::Restore("user"));
        // Another app copied between pastes: nothing is carried over.
        let (third, _) = r.begin(30);
        assert!(r.commit(third, "user", 32));
        let (_, carried) = r.begin(33);
        assert_eq!(carried, None);
        assert_eq!(due(&mut r, third, 33), Due::Superseded);
    }

    #[test]
    fn a_commit_after_a_newer_begin_is_dropped() {
        let mut r = Restorer::new();
        let (old, _) = r.begin(1);
        let (new, _) = r.begin(1);
        assert!(!r.commit(old, "stale", 2));
        assert_eq!(due(&mut r, new, 2), Due::Superseded, "nothing pending");
    }

    #[test]
    fn terminals_paste_with_shift_and_remote_desktop_waits_longer() {
        assert_eq!(shortcut("ConsoleWindowClass", ""), Shortcut::ControlV);
        assert_eq!(
            shortcut("CASCADIA_HOSTING_WINDOW_CLASS", "Windows.UI.Input.InputSite.WindowClass"),
            Shortcut::ControlShiftV
        );
        assert_eq!(shortcut("Chrome_WidgetWin_1", "Chrome_RenderWidgetHostHWND"), Shortcut::ControlV);
        assert!(remote_desktop("mstsc") && remote_desktop("MSRDC") && !remote_desktop("msedge"));
        assert_eq!(timing(true).before_restore.as_secs(), 3);
        assert_eq!(timing(true).before_keys.as_millis(), 400);
        assert_eq!(timing(false).before_restore.as_millis(), 500);
    }

    #[test]
    fn chords_leave_a_held_control_alone_and_nest_shift() {
        assert_eq!(chord(Shortcut::ControlV, false), [(0x11, true), (0x56, true), (0x56, false), (0x11, false)]);
        assert_eq!(chord(Shortcut::ControlV, true), [(0x56, true), (0x56, false)]);
        assert_eq!(
            chord(Shortcut::ControlShiftV, false),
            [(0x11, true), (0x10, true), (0x56, true), (0x56, false), (0x10, false), (0x11, false)]
        );
    }

    #[test]
    fn a_refused_send_releases_exactly_what_it_pressed() {
        let keys = chord(Shortcut::ControlShiftV, false);
        assert_eq!(after_partial_send(&keys, 0), (vec![], false));
        assert_eq!(after_partial_send(&keys, 2), (vec![0x10, 0x11], false));
        assert_eq!(after_partial_send(&keys, 3), (vec![0x56, 0x10, 0x11], true));
        assert_eq!(after_partial_send(&keys, 6), (vec![], true));
        let held = chord(Shortcut::ControlV, true);
        assert_eq!(after_partial_send(&held, 1), (vec![0x56], true), "a held Control is never released");
    }

    proptest! {
        /// Whatever pastes, copies and timers interleave, a restore only
        /// ever puts back a user's clipboard while GemVoice's newest paste
        /// is the clipboard's content, and at most once per paste.
        #[test]
        fn restores_only_over_our_own_newest_paste(steps in proptest::collection::vec(0u8..3, 1..40)) {
            let mut r: Restorer<u32> = Restorer::new();
            let mut seq = 0u32;
            let mut gens: Vec<u64> = Vec::new();
            let mut ours: Option<u32> = None;
            for step in steps {
                match step {
                    0 => {
                        let (g, _) = r.begin(seq);
                        seq += 1;
                        ours = Some(seq);
                        r.commit(g, 7, seq);
                        gens.push(g);
                    }
                    1 => {
                        seq += 1;
                    }
                    _ => {
                        if let Some(&g) = gens.first() {
                            gens.remove(0);
                            if let Due::Restore(_) = due(&mut r, g, seq) {
                                prop_assert_eq!(ours, Some(seq));
                                prop_assert!(gens.iter().all(|&later| later < g) );
                                seq += 1;
                                ours = None;
                            }
                        }
                    }
                }
            }
        }
    }
}
