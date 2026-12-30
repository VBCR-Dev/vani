// Ports ResumePreviewFileTests. The unfitted page holds the header, so it is read once and removed in the same step
// (gap 30). The page here is made up.

use std::path::PathBuf;

use tempfile::TempDir;

use super::*;

fn folder() -> (TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("resumes").join(".tmp");
    fs::create_dir_all(&dir).unwrap();
    (root, dir)
}

fn take_at(path: &std::path::Path) -> Result<String, ResumePreviewFileFailure> {
    take(path.to_str().unwrap())
}

#[cfg(unix)]
#[test]
fn only_a_page_of_vanis_own_name_and_folder_is_a_preview_path() {
    for good in [
        "/s/resumes/.tmp/preview-1.html",
        "/a b/resumes/.tmp/preview-424242.html",
    ] {
        assert!(is_preview_path(good), "{good}");
    }
    for bad in [
        "",
        "preview-1.html",
        "resumes/.tmp/preview-1.html",
        "/s/resumes/.tmp/preview-.html",
        "/s/resumes/.tmp/preview-1a.html",
        "/s/resumes/.tmp/preview-1.htm",
        "/s/resumes/.tmp/Preview-1.html",
        "/s/resumes/tmp/preview-1.html",
        "/s/other/.tmp/preview-1.html",
        "/s/.tmp/preview-1.html",
        "/s/resumes/.tmp/x/preview-1.html",
        "/s/resumes/.tmp/preview-1.html\0",
        "/s/resumes/.tmp/../preview-1.html",
        "/s/resumes/.tmp/preview-١.html",
    ] {
        assert!(!is_preview_path(bad), "{bad:?}");
    }
}

#[test]
fn the_text_is_read_and_the_file_is_gone() {
    let (_root, dir) = folder();
    let file = dir.join("preview-9.html");
    fs::write(&file, "<html>made-up header and bullets</html>").unwrap();
    assert_eq!(
        take_at(&file).unwrap(),
        "<html>made-up header and bullets</html>"
    );
    assert!(!file.exists());
    assert!(take_at(&file).is_err(), "gone is gone");
}

#[test]
fn an_oversized_empty_or_non_text_page_is_refused_and_still_removed() {
    let (_root, dir) = folder();
    let pages = [
        vec![b'a'; MAX_BYTES + 1],
        Vec::new(),
        vec![0xFF, 0xFE, 0x00, 0xC3, 0x28],
    ];
    for (i, data) in pages.into_iter().enumerate() {
        let file = dir.join(format!("preview-{i}.html"));
        fs::write(&file, data).unwrap();
        assert!(take_at(&file).is_err(), "{i}");
        assert!(
            !file.exists(),
            "{i} held the header: removed even though it was refused"
        );
    }
    let exact = dir.join("preview-4.html");
    fs::write(&exact, vec![b'a'; MAX_BYTES]).unwrap();
    assert_eq!(
        take_at(&exact).unwrap().len(),
        MAX_BYTES,
        "the bound itself is allowed"
    );
}

#[test]
fn a_folder_a_missing_file_or_another_place_is_refused_and_left_alone() {
    let (_root, dir) = folder();
    let folder = dir.join("preview-6.html");
    fs::create_dir(&folder).unwrap();
    assert!(take_at(&folder).is_err());
    assert!(folder.is_dir());

    assert!(take_at(&dir.join("preview-7.html")).is_err());

    let elsewhere = dir.parent().unwrap().join("preview-8.html");
    fs::write(&elsewhere, "<html>x</html>").unwrap();
    assert!(
        take_at(&elsewhere).is_err(),
        "a path of another shape is not touched"
    );
    assert!(elsewhere.exists());
}

#[cfg(unix)]
#[test]
fn a_link_is_refused_and_left_alone() {
    let (_root, dir) = folder();
    let target = dir.parent().unwrap().join("elsewhere.html");
    fs::write(&target, "<html>not a preview</html>").unwrap();
    let link = dir.join("preview-5.html");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(take_at(&link).is_err());
    assert!(
        target.exists(),
        "the link's target is never read or removed"
    );
    assert_eq!(
        fs::read_link(&link).unwrap(),
        target,
        "the link itself is left too"
    );
}
