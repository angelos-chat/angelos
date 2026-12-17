use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use hermes_core::{
    HermesClient,
    composer::MAX_ATTACHMENT_BYTES,
    models::{AttachmentResult, PromptAttachment},
};
use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo, CGPDFBox,
    CGPDFDocument, CGPDFPage,
};
use tokio::io::AsyncReadExt;

/// The pictures one message may carry: the gateway refuses more with `invalid_params`
/// (`session_ingress_media.py` `_ATTACHMENT_LIMIT`). Other files go as `@file:` references
/// and do not count; so do PDFs, except in messaging chats, where they go as page pictures.
const MAX_PICTURES: usize = 10;
const MAX_PAGE_SIDE: f64 = 2048.;

pub struct Prepared {
    pub references: Vec<String>,
    pub text: String,
    pub files: Vec<PromptAttachment>,
    pub notes: Vec<String>,
}

pub fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Attachment".into())
}

pub async fn stage(
    client: &HermesClient,
    gateway: &str,
    session: &str,
    profile: &str,
    text: &str,
    paths: &[PathBuf],
    messaging: bool,
) -> Result<Prepared, String> {
    let mut files = Vec::new();
    let mut refs = Vec::new();
    let mut notes = Vec::new();
    let mut pictures = 0;
    for path in paths {
        let name = name(path);
        if !tokio::fs::metadata(path)
            .await
            .map_err(|error| format!("{name}: {error}"))?
            .is_file()
        {
            return Err(format!("{name} is not a regular file."));
        }
        let source = tokio::fs::File::open(path)
            .await
            .map_err(|error| format!("{name}: {error}"))?;
        let mut data = Vec::new();
        source
            .take(u64::from(MAX_ATTACHMENT_BYTES) + 1)
            .read_to_end(&mut data)
            .await
            .map_err(|error| format!("{name}: {error}"))?;
        if data.len() > MAX_ATTACHMENT_BYTES as usize {
            return Err(format!(
                "{name} exceeds the {} MB attachment limit.",
                MAX_ATTACHMENT_BYTES / (1024 * 1024)
            ));
        }
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let mut items = Vec::<AttachmentResult>::new();
        let as_pages = messaging && mime.essence_str() == "application/pdf";
        if (as_pages || mime.type_().as_str() == "image") && pictures == MAX_PICTURES {
            return Err(format!(
                "A message can carry at most {MAX_PICTURES} pictures; {name} would go over."
            ));
        }
        if as_pages {
            // The gateway stages files only for its own chats (`session_policy.py`
            // `policy_for_source`), so a Telegram chat gets the pages as pictures.
            let room = MAX_PICTURES - pictures;
            let (pages, count) = tokio::task::spawn_blocking(move || pdf_pages(&data, room))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| format!("{name}: {error}"))?;
            if count > pages.len() {
                notes.push(format!(
                    "Attached the first {} of {count} pages of {name}: a message carries at most \
                     {MAX_PICTURES} pictures.",
                    pages.len()
                ));
            }
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy())
                .unwrap_or_default();
            for (index, page) in pages.into_iter().enumerate() {
                items.push(
                    client
                        .attach_image(
                            gateway.into(),
                            session.into(),
                            Some(profile.into()),
                            STANDARD.encode(page),
                            format!("{stem}-page{}.png", index + 1),
                        )
                        .await
                        .map_err(|error| format!("Could not upload {name}: {error}"))?,
                );
            }
        } else if mime.type_().as_str() == "image" {
            items.push(
                client
                    .attach_image(
                        gateway.into(),
                        session.into(),
                        Some(profile.into()),
                        STANDARD.encode(data),
                        name.clone(),
                    )
                    .await
                    .map_err(|error| format!("Could not upload {name}: {error}"))?,
            );
        } else {
            let data_url = format!("data:{mime};base64,{}", STANDARD.encode(data));
            items.push(
                client
                    .attach_file(
                        gateway.into(),
                        session.into(),
                        Some(profile.into()),
                        name.clone(),
                        data_url,
                    )
                    .await
                    .map_err(|error| match error {
                        // The owner stages files only for chats a local app started
                        // (`session_policy.py` `policy_for_source`): a Telegram chat has none.
                        hermes_core::HermesError::Refused { reason, .. }
                            if reason == "permission_denied" =>
                        {
                            format!(
                                "Could not upload {name}: the gateway takes files only in chats \
                                 started in Angelos, not ones from Telegram or other platforms. \
                                 Pictures and PDFs work in any chat."
                            )
                        }
                        error => format!("Could not upload {name}: {error}"),
                    })?,
            );
        }
        pictures += items
            .iter()
            .map(|item| item.attachments.len())
            .sum::<usize>();
        for item in items {
            if item.attachments.is_empty() && item.ref_text.as_deref().is_none_or(str::is_empty) {
                return Err(format!("The gateway returned no attachment for {name}."));
            }
            files.extend(item.attachments);
            refs.extend(item.ref_text);
            notes.extend(item.message);
        }
    }
    let references = refs.clone();
    if !text.is_empty() {
        refs.push(text.to_owned());
    }
    Ok(Prepared {
        references,
        text: refs.join("\n\n"),
        files,
        notes,
    })
}

/// Renders up to `limit` pages of a PDF as PNGs; also returns the page count.
pub(crate) fn pdf_pages(data: &[u8], limit: usize) -> Result<(Vec<Vec<u8>>, usize), String> {
    let bytes = CFData::from_bytes(data);
    let provider = CGDataProvider::with_cf_data(Some(&bytes)).ok_or("Could not read PDF data.")?;
    let document =
        CGPDFDocument::with_provider(Some(&provider)).ok_or("Could not read the PDF.")?;
    let count = CGPDFDocument::number_of_pages(Some(&document));
    if count == 0 || !CGPDFDocument::is_unlocked(Some(&document)) {
        return Err("The PDF is empty or password protected.".into());
    }

    let color = CGColorSpace::new_device_rgb().ok_or("Could not allocate the PDF color space.")?;
    let mut pages = Vec::with_capacity(count.min(limit));
    for number in 1..=count.min(limit) {
        let page =
            CGPDFDocument::page(Some(&document), number).ok_or("Could not read a PDF page.")?;
        let rect = CGPDFPage::box_rect(Some(&page), CGPDFBox::MediaBox);
        let (mut width, mut height) = (rect.size.width, rect.size.height);
        if CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90 {
            std::mem::swap(&mut width, &mut height);
        }
        if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
            return Err("The PDF has an invalid page size.".into());
        }
        let scale = 1.5_f64.min(MAX_PAGE_SIDE / width.max(height));
        let (width, height) = (
            (width * scale).ceil() as usize,
            (height * scale).ceil() as usize,
        );
        let mut pixels = vec![255u8; width * height * 4];
        let target = CGRect::new(
            CGPoint::new(0., 0.),
            CGSize::new(width as f64 / scale, height as f64 / scale),
        );
        {
            // Core Graphics borrows this buffer only until the context is released below.
            let context = unsafe {
                CGBitmapContextCreate(
                    pixels.as_mut_ptr().cast(),
                    width,
                    height,
                    8,
                    width * 4,
                    Some(&color),
                    CGImageAlphaInfo::PremultipliedLast.0,
                )
            }
            .ok_or("Could not allocate a PDF page.")?;
            let transform =
                CGPDFPage::drawing_transform(Some(&page), CGPDFBox::MediaBox, target, 0, true);
            CGContext::scale_ctm(Some(&context), scale, scale);
            CGContext::concat_ctm(Some(&context), transform);
            CGContext::draw_pdf_page(Some(&context), Some(&page));
        }
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgba);
            let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
            writer
                .write_image_data(&pixels)
                .map_err(|error| error.to_string())?;
        }
        pages.push(png);
    }
    Ok((pages, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_pdf_page_as_an_uploadable_png() {
        // A one-page PDF, with a rectangle near the top of the media box.
        let stream = "0 0 0 rg 4 20 12 8 re f\n";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 32] /Resources << >> /Contents 4 0 R >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        ];
        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
        for offset in offsets {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        ));

        let (pages, count) =
            pdf_pages(pdf.as_bytes(), 1).expect("Core Graphics rasterizes the page");
        assert_eq!(count, 1);
        let decoder = png::Decoder::new(std::io::Cursor::new(&pages[0]));
        let mut reader = decoder.read_info().unwrap();
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut bytes).unwrap();
        assert_eq!((frame.width, frame.height), (60, 48));
        let pixel = (10 * 60 + 10) * 4;
        assert_eq!(&bytes[pixel..pixel + 4], &[0, 0, 0, 255]);
    }
}
