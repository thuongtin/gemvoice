//! Clipboard format selection for Windows test fixture snapshots.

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

pub(super) fn concealed(formats: &[u32], exclude: u32, gemvoice: u32) -> bool {
    formats.contains(&exclude) && !formats.contains(&gemvoice)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
