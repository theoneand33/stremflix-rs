use std::path::Path;
use stremflix_rs::library::scan;

#[test]
fn scans_fixture_folder() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/library");
    let result = scan(&dir).unwrap();
    let titles: Vec<&str> = result.items.iter().map(|i| i.title.as_str()).collect();
    // notes.txt is not media; sub/.hidden.mp4 is hidden.
    assert_eq!(titles, ["movie-one", "clip-two"]);
    assert!(result.items[1].path.ends_with("sub/clip-two.mkv"));
    assert!(scan(&dir.join("does-not-exist")).is_err());
}

#[test]
fn scans_opus_and_aac_recordings() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["voice.OPUS", "concert.aac", "voice.opus.part"] {
        std::fs::write(dir.path().join(name), []).unwrap();
    }
    let items = scan(dir.path()).unwrap().items;
    assert_eq!(items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["concert", "voice"]);
    assert_eq!(stremflix_rs::download::file_name("Voice", Some("voice.OPUS")), "Voice.opus");
    let files = [("cover.jpg".into(), 20), ("concert.aac".into(), 10)];
    assert_eq!(stremflix_rs::torrent::media_files(&files), [(1, "concert.aac".into(), 10)]);
}

#[test]
fn mpeg_videos_are_listed_and_keep_their_download_extension() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["movie.M2TS", "clip.mpg", "show.MPEG", "part.vob", "incomplete.mpg.part"] {
        std::fs::write(dir.path().join(name), []).unwrap();
    }
    let items = scan(dir.path()).unwrap().items;
    assert_eq!(items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["clip", "movie", "part", "show"]);
    let files = [("sample.mkv".into(), 5), ("movie.M2TS".into(), 50)];
    assert_eq!(stremflix_rs::torrent::media_files(&files), [(1, "movie.M2TS".into(), 50), (0, "sample.mkv".into(), 5)]);
    assert_eq!(stremflix_rs::download::file_name("Movie", Some("movie.M2TS")), "Movie.m2ts");
}

#[test]
fn media_files_go_by_extension_in_any_case() {
    use stremflix_rs::library::is_media;
    assert!(is_media(Path::new("/x/Film.MKV")) && is_media(Path::new("song.flac")));
    assert!(!is_media(Path::new("/x/film.torrent")) && !is_media(Path::new("/x/mkv")) && !is_media(Path::new("notes.txt")));
}

#[cfg(unix)]
#[test]
fn an_unreadable_subfolder_does_not_block_readable_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("season");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("episode.mkv"), []).unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0)).unwrap();
    std::fs::write(dir.path().join("film.mp4"), []).unwrap();
    let result = scan(dir.path());
    let root = scan(&sub);
    // Privileged test runners may still read a directory with no permission bits.
    let readable = std::fs::read_dir(&sub).is_ok();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
    let result = result.unwrap();
    assert!(result.items.iter().any(|i| i.title == "film"));
    assert_eq!(result.skipped.contains_key(&sub), !readable);
    assert_eq!(root.is_ok(), readable);
}
