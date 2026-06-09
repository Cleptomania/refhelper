//! Filesystem + clipboard I/O: the `.ref` save bundle, image import, clipboard
//! paste/copy, and exporting an individual image back out to a file.

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, anyhow};

use crate::document::{CANVAS_VERSION, CanvasFile, Document, ImageBlob, ItemKind};

/// Result of a clipboard paste.
pub enum Pasted {
    Image { blob: ImageBlob, natural: [f32; 2] },
    Text(String),
}

/// Build an `ImageBlob` from encoded image bytes, detecting format + size.
pub fn import_image_bytes(bytes: Vec<u8>) -> Result<(ImageBlob, [f32; 2])> {
    let reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .context("reading image header")?;
    let format = reader.format();
    let (w, h) = reader.into_dimensions().context("decoding image dimensions")?;
    let ext = format
        .and_then(|f| f.extensions_str().first().copied())
        .unwrap_or("png")
        .to_string();
    Ok((ImageBlob { bytes, ext }, [w as f32, h as f32]))
}

/// Import an image file from disk.
pub fn import_image_path(path: &Path) -> Result<(ImageBlob, [f32; 2])> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    import_image_bytes(bytes)
}

/// Encode raw RGBA8 pixels to PNG, returning a blob + natural size.
fn rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<(ImageBlob, [f32; 2])> {
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| anyhow!("clipboard image buffer size mismatch"))?;
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).context("encoding clipboard image")?;
    Ok((ImageBlob { bytes: out.into_inner(), ext: "png".into() }, [width as f32, height as f32]))
}

/// Does this path look like an image we can import?
fn is_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some(
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tiff" | "tif" | "ico" | "tga"
                | "avif" | "qoi"
        )
    )
}

/// Read whatever is on the clipboard, preferring images over text.
///
/// Order: raw image data (e.g. "copy image" in a browser) → a copied image
/// *file* (file managers put a `text/uri-list` on the clipboard) → plain text.
pub fn clipboard_paste() -> Result<Pasted> {
    let mut clipboard = arboard::Clipboard::new().context("opening clipboard")?;

    if let Ok(img) = clipboard.get_image() {
        let (blob, natural) = rgba_to_png(img.width as u32, img.height as u32, &img.bytes)?;
        return Ok(Pasted::Image { blob, natural });
    }

    if let Ok(paths) = clipboard.get().file_list() {
        for path in &paths {
            if is_image_path(path) {
                if let Ok((blob, natural)) = import_image_path(path) {
                    return Ok(Pasted::Image { blob, natural });
                }
            }
        }
    }

    match clipboard.get_text() {
        Ok(text) if !text.is_empty() => Ok(Pasted::Text(text)),
        _ => Err(anyhow!("clipboard has no image, image file, or text")),
    }
}

/// Copy an image blob to the system clipboard as raw pixels.
pub fn clipboard_copy_image(blob: &ImageBlob) -> Result<()> {
    let img = image::load_from_memory(&blob.bytes).context("decoding image for copy")?.to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut clipboard = arboard::Clipboard::new().context("opening clipboard")?;
    clipboard
        .set_image(arboard::ImageData {
            width: w,
            height: h,
            bytes: std::borrow::Cow::Owned(img.into_raw()),
        })
        .context("writing image to clipboard")
}

pub fn clipboard_copy_text(text: &str) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new().context("opening clipboard")?;
    clipboard.set_text(text.to_string()).context("writing text to clipboard")
}

/// Maximum size we'll download for a pasted image URL.
const MAX_FETCH_BYTES: u64 = 64 * 1024 * 1024;

/// Download an image from an http(s) URL (used when an image URL is pasted,
/// e.g. "Copy Image Address" from a browser). Blocking — call off the UI thread.
pub fn fetch_image_url(url: &str) -> Result<(ImageBlob, [f32; 2])> {
    let mut resp = ureq::get(url)
        .header("User-Agent", "refhelper/0.1 (+image paste)")
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .call()
        .with_context(|| format!("requesting {url}"))?;

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("text/") || content_type.contains("html") {
        return Err(anyhow!("that URL is a web page, not an image"));
    }

    let bytes = resp
        .body_mut()
        .with_config()
        .limit(MAX_FETCH_BYTES)
        .read_to_vec()
        .context("reading downloaded data")?;

    import_image_bytes(bytes)
}

/// Write an image blob to a standalone file (export-out).
pub fn export_image(blob: &ImageBlob, path: &Path) -> Result<()> {
    std::fs::write(path, &blob.bytes).with_context(|| format!("writing {}", path.display()))
}

/// Save the document as a self-contained `.ref` ZIP bundle:
/// `canvas.json` plus an `images/` folder of original image files.
pub fn save_bundle(doc: &Document, path: &Path) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts: zip::write::FileOptions<()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let canvas = CanvasFile { version: CANVAS_VERSION, items: doc.items.clone() };
    let json = serde_json::to_vec_pretty(&canvas).context("serializing canvas")?;
    zip.start_file("canvas.json", opts).context("writing canvas.json")?;
    zip.write_all(&json)?;

    for item in &doc.items {
        if let ItemKind::Image(meta) = &item.kind {
            if let Some(blob) = doc.blobs.get(&item.id) {
                let name = format!("images/{}.{}", item.id, meta.ext);
                let store: zip::write::FileOptions<()> =
                    zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
                zip.start_file(name, store)?;
                zip.write_all(&blob.bytes)?;
            }
        }
    }

    zip.finish().context("finalizing bundle")?;
    Ok(())
}

/// Load a `.ref` bundle back into a document.
pub fn load_bundle(path: &Path) -> Result<Document> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("reading bundle")?;

    let canvas: CanvasFile = {
        let mut entry = archive.by_name("canvas.json").context("bundle missing canvas.json")?;
        let mut buf = String::new();
        entry.read_to_string(&mut buf)?;
        serde_json::from_str(&buf).context("parsing canvas.json")?
    };

    if canvas.version > CANVAS_VERSION {
        return Err(anyhow!(
            "bundle version {} is newer than supported ({CANVAS_VERSION})",
            canvas.version
        ));
    }

    let mut blobs: HashMap<uuid::Uuid, ImageBlob> = HashMap::new();
    for item in &canvas.items {
        if let ItemKind::Image(meta) = &item.kind {
            let name = format!("images/{}.{}", item.id, meta.ext);
            let mut entry =
                archive.by_name(&name).with_context(|| format!("bundle missing {name}"))?;
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            blobs.insert(item.id, ImageBlob { bytes, ext: meta.ext.clone() });
        }
    }

    Ok(Document { items: canvas.items, blobs })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ImageMeta, Item, ItemKind, TextItem};

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    #[ignore = "requires network access; run with --ignored"]
    fn fetch_image_url_downloads_and_decodes() {
        let (blob, natural) = fetch_image_url("https://httpbin.org/image/png").unwrap();
        assert_eq!(blob.ext, "png");
        assert!(natural[0] > 0.0 && natural[1] > 0.0);
    }

    #[test]
    fn import_detects_png_and_size() {
        let (blob, natural) = import_image_bytes(tiny_png()).unwrap();
        assert_eq!(blob.ext, "png");
        assert_eq!(natural, [3.0, 2.0]);
    }

    #[test]
    fn bundle_round_trips_items_and_image_bytes() {
        let id = uuid::Uuid::new_v4();
        let png = tiny_png();
        let mut doc = Document::default();
        doc.items.push(Item {
            id,
            x: 5.0,
            y: 6.0,
            w: 30.0,
            h: 20.0,
            kind: ItemKind::Image(ImageMeta { ext: "png".into(), natural: [3.0, 2.0] }),
        });
        doc.blobs.insert(id, ImageBlob { bytes: png.clone(), ext: "png".into() });
        doc.items.push(Item {
            id: uuid::Uuid::new_v4(),
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 40.0,
            kind: ItemKind::Text(TextItem { text: "hello".into(), ..Default::default() }),
        });

        let path = std::env::temp_dir().join(format!("refhelper_test_{}.ref", uuid::Uuid::new_v4()));
        save_bundle(&doc, &path).unwrap();
        let loaded = load_bundle(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(loaded.items.len(), 2);
        assert_eq!(loaded.blobs.get(&id).unwrap().bytes, png);
        match &loaded.items[1].kind {
            ItemKind::Text(t) => assert_eq!(t.text, "hello"),
            _ => panic!("expected text item"),
        }
    }
}
