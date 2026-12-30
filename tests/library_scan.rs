use std::path::Path;
use stremflix_rs::library::scan;

#[test]
fn scans_fixture_folder() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/library");
    let items = scan(&dir).unwrap();
    let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
    // notes.txt is not media; sub/.hidden.mp4 is hidden.
    assert_eq!(titles, ["movie-one", "clip-two"]);
    assert!(items[1].path.ends_with("sub/clip-two.mkv"));
    assert!(scan(&dir.join("does-not-exist")).is_err());
}

#[test]
fn media_files_go_by_extension_in_any_case() {
    use stremflix_rs::library::is_media;
    assert!(is_media(Path::new("/x/Film.MKV")) && is_media(Path::new("song.flac")));
    assert!(!is_media(Path::new("/x/film.torrent")) && !is_media(Path::new("/x/mkv")) && !is_media(Path::new("notes.txt")));
}

#[cfg(unix)]
#[test]
fn a_rescan_never_reports_an_unreadable_subfolder_as_empty() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("season");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("episode.mkv"), []).unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0)).unwrap();
    let result = scan(dir.path());
    // Privileged test runners may still read a directory with no permission bits.
    let readable = std::fs::read_dir(&sub).is_ok();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
    if readable {
        assert_eq!(result.unwrap().len(), 1);
    } else {
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    }
}
