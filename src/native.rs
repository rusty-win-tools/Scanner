use anyhow::{Context, Result, bail, ensure};
use image::{RgbImage, imageops};
use pulse_ui::Latest;
use std::{
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    Globalization::Language,
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
        ExifOrientationMode, SoftwareBitmap,
    },
    Media::{
        Capture::{
            Frames::{
                MediaFrameReader, MediaFrameReaderStartStatus, MediaFrameSourceGroup,
                MediaFrameSourceKind,
            },
            MediaCapture, MediaCaptureInitializationSettings, MediaCaptureMemoryPreference,
            MediaCaptureSharingMode, MediaStreamType, StreamingCaptureMode,
        },
        MediaProperties::MediaEncodingSubtypes,
        Ocr::OcrEngine,
    },
    Storage::Streams::{Buffer, DataReader, DataWriter, InMemoryRandomAccessStream},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};

use crate::{
    process::{self, LONG_EDGE},
    worker::Control,
};

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

// WinRT actions and operations use the same completion protocol. Keep cancellation
// responsive even when a device goes away during initialization.
macro_rules! complete {
    ($operation:expr,$ctl:expr) => {{
        let op = $operation?;
        let start = Instant::now();
        while op.Status()?.0 == 0 {
            if $ctl.cancelled() || start.elapsed() > Duration::from_secs(30) {
                let _ = op.Cancel();
                bail!("Windows operation cancelled or timed out");
            }
            thread::sleep(Duration::from_millis(15));
        }
        op.GetResults()?
    }};
}

#[derive(Clone)]
pub struct Camera {
    pub name: String,
    group: HSTRING,
    stream: HSTRING,
}

pub fn cameras(ctl: &Control) -> Result<Vec<Camera>> {
    let _apartment = Apartment::enter()?;
    let mut list = Vec::new();
    let groups = complete!(MediaFrameSourceGroup::FindAllAsync(), ctl);
    for group in groups {
        let sources = group.SourceInfos()?;
        for kind in [MediaStreamType::VideoRecord, MediaStreamType::VideoPreview] {
            if let Some(source) = (&sources).into_iter().find(|s| {
                s.SourceKind().ok() == Some(MediaFrameSourceKind::Color)
                    && s.MediaStreamType().ok() == Some(kind)
            }) {
                list.push(Camera {
                    name: group.DisplayName()?.to_string_lossy(),
                    group: group.Id()?,
                    stream: source.Id()?,
                });
                break;
            }
        }
    }
    ensure!(
        !list.is_empty(),
        "No color camera found. Connect a webcam and check Windows camera privacy settings, then refresh."
    );
    Ok(list)
}

pub fn bgra_to_rgb(mut data: Vec<u8>, w: u32, h: u32) -> Result<RgbImage> {
    let pixels = u64::from(w) * u64::from(h);
    ensure!(
        pixels > 0 && pixels <= 12_000_000 && data.len() as u64 == pixels * 4,
        "Unexpected camera buffer size"
    );
    for i in 0..pixels as usize {
        let (b, g, r) = (data[4 * i], data[4 * i + 1], data[4 * i + 2]);
        data[3 * i..3 * i + 3].copy_from_slice(&[r, g, b]);
    }
    data.truncate(3 * pixels as usize);
    RgbImage::from_raw(w, h, data).context("Unsupported video frame")
}

fn bitmap_rgb(bitmap: &SoftwareBitmap) -> Result<RgbImage> {
    let w = bitmap.PixelWidth()?;
    let h = bitmap.PixelHeight()?;
    ensure!(
        w > 0 && h > 0 && i64::from(w) * i64::from(h) <= 12_000_000,
        "Camera or codec returned a frame over 12 MP"
    );
    let converted;
    let bitmap = if bitmap.BitmapPixelFormat()? == BitmapPixelFormat::Bgra8 {
        bitmap
    } else {
        converted = SoftwareBitmap::ConvertWithAlpha(
            bitmap,
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Ignore,
        )?;
        &converted
    };
    let size = (w * h * 4) as u32;
    let buffer = Buffer::Create(size)?;
    buffer.SetLength(size)?;
    bitmap.CopyToBuffer(&buffer)?;
    let mut data = vec![0u8; size as usize];
    DataReader::FromBuffer(&buffer)?.ReadBytes(&mut data)?;
    bgra_to_rgb(data, w as u32, h as u32)
}

pub struct Frame {
    pub image: Arc<RgbImage>,
    pub preview: RgbImage,
    pub when: Instant,
}

struct Capture(MediaCapture);
impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

struct Reader(MediaFrameReader, i64);
impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.0.RemoveFrameArrived(self.1);
        if let Ok(stop) = self.0.StopAsync() {
            let start = Instant::now();
            while stop.Status().is_ok_and(|s| s.0 == 0) && start.elapsed() < Duration::from_secs(2)
            {
                thread::sleep(Duration::from_millis(12));
            }
        }
        let _ = self.0.Close();
    }
}

pub fn stream(camera: Camera, frames: Arc<Latest<Frame>>, ctl: &Control) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let group = complete!(MediaFrameSourceGroup::FromIdAsync(&camera.group), ctl);
    let settings = MediaCaptureInitializationSettings::new()?;
    settings.SetSourceGroup(&group)?;
    settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
    settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
    settings.SetSharingMode(MediaCaptureSharingMode::SharedReadOnly)?;
    let capture = Capture(MediaCapture::new()?);
    complete!(capture.0.InitializeWithSettingsAsync(&settings), ctl);
    let source = capture.0.FrameSources()?.Lookup(&camera.stream)?;
    let make_reader = || -> Result<MediaFrameReader> {
        Ok(complete!(
            capture
                .0
                .CreateFrameReaderWithSubtypeAsync(&source, &MediaEncodingSubtypes::Bgra8()?),
            ctl
        ))
    };
    let reader = match make_reader() {
        Ok(reader) => reader,
        Err(_) if !ctl.cancelled() => complete!(capture.0.CreateFrameReaderAsync(&source), ctl),
        Err(e) => return Err(e),
    };
    let (send, recv) = mpsc::sync_channel(1);
    let token = reader.FrameArrived(&TypedEventHandler::new(move |_, _| {
        let _ = send.try_send(());
        Ok(())
    }))?;
    let reader = Reader(reader, token);
    let status = complete!(reader.0.StartAsync(), ctl);
    ensure!(
        status == MediaFrameReaderStartStatus::Success,
        "Camera reader failed (status {}). Close other camera apps or select another webcam.",
        status.0
    );
    let mut last = Instant::now();
    while !ctl.cancelled() {
        ensure!(
            last.elapsed() < Duration::from_secs(8),
            "Camera stopped delivering frames. Reconnect it and try again."
        );
        if recv.recv_timeout(Duration::from_millis(90)).is_err() {
            continue;
        }
        let Ok(frame) = reader.0.TryAcquireLatestFrame() else {
            continue;
        };
        let bitmap = frame.VideoMediaFrame()?.SoftwareBitmap()?;
        let pixels = bitmap_rgb(&bitmap);
        let _ = bitmap.Close();
        let _ = frame.Close();
        let image = Arc::new(pixels?);
        let (w, h) = process::fit(image.width(), image.height(), 1024);
        let preview = imageops::thumbnail(&*image, w, h);
        last = Instant::now();
        frames.post(Frame {
            image,
            preview,
            when: last,
        });
        thread::sleep(Duration::from_millis(65));
    }
    Ok(())
}

pub fn heif(bytes: &[u8], ctl: &Control) -> Result<RgbImage> {
    let _apartment = Apartment::enter()?;
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    let n = complete!(stream.WriteAsync(&writer.DetachBuffer()?), ctl);
    ensure!(n as usize == bytes.len(), "Incomplete HEIF data");
    stream.Seek(0)?;
    let decoder = complete!(BitmapDecoder::CreateAsync(&stream), ctl);
    let (w, h) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    ensure!(
        w > 0 && h > 0 && w <= 16_384 && h <= 16_384 && u64::from(w) * u64::from(h) <= 52_000_000,
        "HEIF outside the 52 MP limit"
    );
    let transform = BitmapTransform::new()?;
    let (w, h) = process::fit(w, h, LONG_EDGE);
    transform.SetScaledWidth(w)?;
    transform.SetScaledHeight(h)?;
    let bitmap = complete!(
        decoder.GetSoftwareBitmapTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Ignore,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb
        ),
        ctl
    );
    bitmap_rgb(&bitmap)
}

pub fn languages() -> Result<Vec<(String, String)>> {
    let _apartment = Apartment::enter()?;
    let mut languages = Vec::new();
    for lang in OcrEngine::AvailableRecognizerLanguages()? {
        languages.push((
            lang.DisplayName()?.to_string_lossy(),
            lang.LanguageTag()?.to_string_lossy(),
        ));
    }
    ensure!(
        !languages.is_empty(),
        "Install a Windows OCR language pack first."
    );
    Ok(languages)
}

pub fn recognize(image: &RgbImage, tag: &str, ctl: &Control) -> Result<String> {
    let _apartment = Apartment::enter()?;
    let engine = if tag.is_empty() {
        OcrEngine::TryCreateFromUserProfileLanguages()
    } else {
        OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from(tag))?)
    }
    .context("No matching Windows OCR language. Check installed language packs.")?;
    let max = OcrEngine::MaxImageDimension()?;
    ensure!(max > 0, "Windows OCR has no supported image size");
    let (w, h) = process::fit(image.width(), image.height(), max);
    let gray = if image.width() != w || image.height() != h {
        imageops::grayscale(&imageops::thumbnail(image, w, h))
    } else {
        imageops::grayscale(image)
    };
    let writer = DataWriter::new()?;
    writer.WriteBytes(gray.as_raw())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        w as i32,
        h as i32,
    )?;
    let result = complete!(engine.RecognizeAsync(&bitmap), ctl);
    let mut text = String::new();
    for line in result.Lines()? {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line.Text()?.to_string_lossy());
    }
    ensure!(
        !text.trim().is_empty(),
        "No text detected. Check orientation, crop, contrast and language."
    );
    ensure!(text.len() <= 512 * 1024, "OCR result exceeds 512 KiB");
    Ok(text)
}
