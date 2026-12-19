//! Generate posters off the UI thread. Never launch a file without an explicit click.
use std::path::Path;
use windows::{
    Storage::{
        FileProperties::{ThumbnailMode, ThumbnailType},
        StorageFile,
        Streams::DataReader,
    },
    System::Launcher,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, Result},
};

fn with_file<T>(path: &Path, run: impl FnOnce(StorageFile) -> Result<T>) -> Result<T> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: paired with a successful initialization on this worker.
            unsafe { RoUninitialize() }
        }
    }
    // SAFETY: only called from a blocking background thread.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _guard = Apartment;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join()?;
    run(file)
}
pub(super) fn play(path: &Path) -> Result<bool> {
    with_file(path, |file| {
        if !file.ContentType()?.to_string().starts_with("video/") {
            return Ok(false);
        }
        Launcher::LaunchFileAsync(&file)?.join()
    })
}

#[test]
#[ignore = "requires a local video at PIGEON_TEST_VIDEO and a Windows thumbnail provider"]
fn windows_poster_decodes() {
    let path = std::env::var_os("PIGEON_TEST_VIDEO").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fresh = temp.path().join(Path::new(&path).file_name().unwrap());
    std::fs::copy(path, &fresh).unwrap();
    for _ in 0..2 {
        let bytes = poster(&fresh).unwrap();
        eprintln!(
            "poster: {} bytes, {:?}",
            bytes.len(),
            image::guess_format(&bytes)
        );
        assert!(super::decode_preview(std::io::Cursor::new(bytes), true).is_some());
    }
}
pub(super) fn poster(path: &Path) -> Result<Vec<u8>> {
    with_file(path, |file| {
        let thumb = file
            .GetThumbnailAsyncOverloadDefaultOptions(ThumbnailMode::VideosView, 340)?
            .join()?;
        let size = thumb.Size()?;
        if !(1..=1024 * 1024).contains(&size) || thumb.Type()? != ThumbnailType::Image {
            return Ok(vec![]);
        }
        let reader = DataReader::CreateDataReader(&thumb)?;
        let mut bytes = vec![0; reader.LoadAsync(size as u32)?.join()? as usize];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    })
}
