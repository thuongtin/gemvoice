use super::*;
use std::io::{Cursor, Read};

fn sample(name: &str) -> Asset {
    Asset {
        name: name.into(),
        bytes: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
    }
}

#[test]
fn pinned_assets_have_unique_names_codes_and_digests() {
    let mut codes = std::collections::HashSet::new();
    let mut files = std::collections::HashSet::new();
    assert_eq!(PACKS.len(), 37);
    for p in PACKS.iter() {
        assert!(files.insert(&p.id));
        assert!(p.id.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
        assert_eq!(p.sha256.len(), 64);
        assert!(!p.languages.is_empty());
        for [code, _, _] in &p.languages {
            assert!(codes.insert(code));
            assert_eq!(language(code).unwrap().id, p.id);
        }
    }
    assert_eq!(language("en").unwrap().id, "en-ru-uk");
    assert_eq!(language("vi").unwrap().bytes, 36_794_068);
    assert!(pack("../vi").is_err());
}

#[test]
fn short_long_and_same_size_corruption_never_publish_or_damage_an_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let tiny = Tiny::new(dir.path());
    let assets = [sample("shared.gz"), sample("pack.gz")];
    fs::create_dir_all(&tiny.root).unwrap();
    fs::write(tiny.root.join("pack.gz"), b"old").unwrap();
    for bad in [b"ab".as_slice(), b"abd", b"abcd"] {
        let err = tiny
            .install_set(assets.iter(), &false.into(), |name| {
                Ok(Cursor::new(if name == "pack.gz" { bad } else { b"abc" }))
            })
            .unwrap_err();
        assert!(err.contains("damaged"));
        assert_eq!(fs::read(tiny.root.join("pack.gz")).unwrap(), b"old");
        assert!(!tiny.root.join("shared.gz").exists());
        assert_eq!(fs::read_dir(&tiny.root).unwrap().count(), 2);
    }
    tiny.install_set(assets.iter(), &false.into(), |_| Ok(Cursor::new(b"abc"))).unwrap();
    assert_eq!(fs::read(tiny.root.join("pack.gz")).unwrap(), b"abc");
    assert_eq!(tiny.status().progress.done, 6);
}

#[test]
fn cancelling_during_a_read_cleans_staging_and_refresh_does_not_touch_active_files() {
    struct Interrupt<'a>(&'a AtomicBool);
    impl Read for Interrupt<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf[0] = b'a';
            self.0.store(true, Ordering::Release);
            Ok(1)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let tiny = Tiny::new(dir.path());
    fs::create_dir_all(&tiny.root).unwrap();
    let stale = tiny.root.join(".tiny-old.part");
    fs::write(&stale, b"old").unwrap();
    let cancel = lock(&tiny.transfer).cancel.clone();
    let result = tiny.install_set([sample("pack.gz")].iter(), &cancel, |_| {
        assert!(!stale.exists());
        tiny.status();
        assert_eq!(fs::read_dir(&tiny.root).unwrap().count(), 2);
        assert!(tiny.writer().is_err());
        Ok(Interrupt(&cancel))
    });
    assert!(result.unwrap_err().contains("cancelled"));
    assert_eq!(fs::read_dir(&tiny.root).unwrap().count(), 1);
    assert!(!tiny.root.join("pack.gz").exists());
}

#[test]
fn deleting_last_pack_removes_shared_files_and_keeps_other_data() {
    let dir = tempfile::tempdir().unwrap();
    let tiny = Tiny::new(dir.path());
    fs::create_dir_all(&tiny.root).unwrap();
    for asset in SHARED.iter().chain([&PACKS[0].asset(), &PACKS[1].asset()]) {
        fs::File::create(tiny.root.join(&asset.name)).unwrap().set_len(asset.bytes).unwrap();
    }
    assert_eq!(tiny.status().installed.len(), 2);
    assert!(PACKS[0].asset().read(&tiny).is_err(), "size alone cannot authenticate a model");
    tiny.delete("vi").unwrap();
    assert_eq!(tiny.status().installed, ["en-ru-uk"]);
    tiny.delete("en-ru-uk").unwrap();
    assert_eq!(tiny.status().disk, 0);
    assert!(tiny.root.join("install.lock").exists());
}
