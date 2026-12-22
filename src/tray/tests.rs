use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{
            EnumResourceLanguagesW, EnumResourceNamesW, FindResourceW, LoadResource, LockResource,
            SizeofResource,
        },
        UI::WindowsAndMessaging::{RT_GROUP_ICON, RT_MANIFEST, RT_VERSION},
    },
    core::{BOOL, PCWSTR},
};

unsafe extern "system" fn name(_: HMODULE, _: PCWSTR, name: PCWSTR, found: isize) -> BOOL {
    unsafe { (*(found as *mut Vec<usize>)).push(name.0 as usize) };
    BOOL(1)
}

unsafe extern "system" fn language(
    _: HMODULE,
    _: PCWSTR,
    _: PCWSTR,
    language: u16,
    found: isize,
) -> BOOL {
    unsafe { (*(found as *mut Vec<u16>)).push(language) };
    BOOL(1)
}

fn resource(kind: PCWSTR) -> &'static [u8] {
    unsafe {
        let found = FindResourceW(None, PCWSTR(1 as _), kind);
        assert!(!found.is_invalid());
        let data = LoadResource(None, found).unwrap();
        let size = SizeofResource(None, found) as usize;
        std::slice::from_raw_parts(LockResource(data).cast::<u8>(), size)
    }
}

fn names(kind: PCWSTR) -> Vec<usize> {
    let mut found = Vec::new();
    unsafe {
        let _ = EnumResourceNamesW(None, kind, Some(name), &raw mut found as isize);
    }
    found
}

#[test]
fn the_program_carries_one_manifest_its_version_and_the_trays_icons() {
    assert_eq!(names(RT_MANIFEST), [1]);
    let mut languages: Vec<u16> = Vec::new();
    unsafe {
        EnumResourceLanguagesW(
            None,
            RT_MANIFEST,
            PCWSTR(1 as _),
            Some(language),
            &raw mut languages as isize,
        )
        .unwrap();
    }
    assert_eq!(languages.len(), 1, "{languages:?}");
    let manifest = String::from_utf8_lossy(resource(RT_MANIFEST));
    for wanted in [
        "asInvoker",
        "PerMonitorV2",
        "Microsoft.Windows.Common-Controls",
    ] {
        assert!(manifest.contains(wanted), "{manifest}");
    }
    assert_eq!(names(RT_GROUP_ICON), [1, 2]);

    let (pairs, _) = resource(RT_VERSION).as_chunks::<2>();
    let version: Vec<u16> = pairs.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
    let version = String::from_utf16_lossy(&version);
    assert!(version.contains(env!("CARGO_PKG_VERSION")), "{version}");
    assert!(version.contains("FlyHighScaling.exe"), "{version}");
}
