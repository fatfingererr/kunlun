//! The PDF of a table export ([`super::table_image::render_pages`]): one A4 landscape page per page
//! image, the page filled with the sheet's background (the window's, [`Palette`]), the image placed
//! at the top left inside the page's margin at the size the drawing gives it, with the page's number
//! (`2 / 3`) in the hint colour at the bottom right in Helvetica, one of the fonts every PDF reader
//! has.
//!
//! A page's image is lossless: the image's PNG encoding is zlib data a PDF reads as it is
//! (`FlateDecode` with the PNG predictors), so the IDAT data of the PNG becomes the image's stream
//! ([`idat`]). The text of a page is part of its image and cannot be selected. The document's
//! title is the sheet's, in UTF-16.

use std::fmt::Write as _;
use std::io;

use super::export::{Palette, Rgb};
use super::screenshot::encode_png;
use super::table_image::{PageImage, PAGE_H, PAGE_MARGIN, PAGE_W};

/// The PNG's signature.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];

/// The zlib data of the image data of `png`, its IDAT chunks joined; an error for data that is not
/// a PNG.
pub fn idat(png: &[u8]) -> io::Result<Vec<u8>> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("not a PNG: {what}"));
    let mut rest = png.strip_prefix(&PNG_SIGNATURE).ok_or_else(|| bad("no signature"))?;
    let mut out = Vec::new();
    while rest.len() >= 12 {
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let kind = &rest[4..8];
        let data = rest.get(8..8 + len).ok_or_else(|| bad("a chunk runs past the end"))?;
        if kind == b"IDAT" {
            out.extend_from_slice(data);
        }
        if kind == b"IEND" {
            break;
        }
        rest = rest.get(12 + len..).ok_or_else(|| bad("a chunk runs past the end"))?;
    }
    if out.is_empty() {
        return Err(bad("no image data"));
    }
    Ok(out)
}

/// `text` as a PDF text string: UTF-16BE with its byte order mark, in hex.
fn text_string(text: &str) -> String {
    let mut out = String::from("<FEFF");
    for unit in text.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

/// A PDF being written: its bytes and where each object starts.
struct Writer {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
}

impl Writer {
    /// Starts object `n` (numbered from 1, in order).
    fn object(&mut self, n: usize, body: &[u8]) {
        debug_assert_eq!(n, self.offsets.len() + 1);
        self.offsets.push(self.bytes.len());
        self.bytes.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
        self.bytes.extend_from_slice(body);
        self.bytes.extend_from_slice(b"\nendobj\n");
    }

    /// Object `n`: a stream of `data` with the entries `dict` besides its length.
    fn stream(&mut self, n: usize, dict: &str, data: &[u8]) {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.object(n, &body);
    }
}

/// `color` as the operands of a PDF colour operator: `0.106 0.106 0.106`.
fn rgb_operands(color: Rgb) -> String {
    color.map(|c| format!("{:.3}", f32::from(c) / 255.0)).join(" ")
}

/// A PDF of `pages`, titled `title`, each page filled with the `palette`'s background and numbered
/// in its hint colour.
pub fn pdf(title: &str, pages: &[PageImage], palette: &Palette) -> io::Result<Vec<u8>> {
    if pages.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no page"));
    }
    let mut w = Writer {
        bytes: b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec(),
        offsets: Vec::new(),
    };
    // 1 catalog, 2 page tree, 3 font, 4 information; then a page, its contents and its image for
    // each page.
    let page_obj = |i: usize| 5 + 3 * i;
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", page_obj(i))).collect();
    w.object(1, b"<< /Type /Catalog /Pages 2 0 R >>");
    w.object(
        2,
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).as_bytes(),
    );
    w.object(
        3,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    );
    w.object(
        4,
        format!("<< /Title {} /Producer (kunlun-trading-app) >>", text_string(title)).as_bytes(),
    );
    for (i, page) in pages.iter().enumerate() {
        let n = page_obj(i);
        let [width, height] = page.image.size;
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W} {PAGE_H}] /Resources << /Font << /F1 3 0 R >> /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
            n + 2,
            n + 1
        );
        w.object(n, page_dict.as_bytes());
        let (x, y) = (PAGE_MARGIN, PAGE_H - PAGE_MARGIN - page.height_pt);
        let number = format!("{} / {}", i + 1, pages.len());
        // Helvetica's digits are 0.556 em wide, a space 0.278 and a slash 0.278.
        let number_w = 8.0 * (0.556 * number.chars().filter(char::is_ascii_digit).count() as f32 + 0.278 * 3.0);
        let contents = format!(
            "q\n{} rg\n0 0 {PAGE_W} {PAGE_H} re\nf\nQ\nq\n{:.3} 0 0 {:.3} {x:.3} {y:.3} cm\n/Im0 Do\nQ\nBT\n{} rg\n/F1 8 Tf\n{:.3} {:.3} Td\n({number}) Tj\nET",
            rgb_operands(palette.background),
            page.width_pt,
            page.height_pt,
            rgb_operands(palette.hint),
            PAGE_W - PAGE_MARGIN - number_w,
            PAGE_MARGIN / 2.0
        );
        w.stream(n + 1, "", contents.as_bytes());
        let data = idat(&encode_png(page.image.size, &page.image.rgba)?)?;
        let image = format!(
            "/Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns {width} >>"
        );
        w.stream(n + 2, &image, &data);
    }
    let xref = w.bytes.len();
    let mut tail = format!("xref\n0 {}\n0000000000 65535 f \n", w.offsets.len() + 1);
    for offset in &w.offsets {
        let _ = writeln!(tail, "{offset:010} 00000 n ");
    }
    let _ = write!(
        tail,
        "trailer\n<< /Size {} /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        w.offsets.len() + 1
    );
    w.bytes.extend_from_slice(tail.as_bytes());
    Ok(w.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::table_image::{
        render_pages,
        tests::{sheet, DARK},
        Image,
    };

    /// The text of `pdf`, its binary parts replaced: for looking for words, not for offsets.
    fn text_of(pdf: &[u8]) -> String {
        String::from_utf8_lossy(pdf).into_owned()
    }

    /// Where `needle` last starts in `hay`.
    fn rfind(hay: &[u8], needle: &[u8]) -> usize {
        hay.windows(needle.len())
            .rposition(|w| w == needle)
            .unwrap_or_else(|| panic!("no {:?}", String::from_utf8_lossy(needle)))
    }

    /// The number written from `at` in `doc`, up to a space or a line's end.
    fn number_at(doc: &[u8], at: usize) -> usize {
        let digits: String = doc[at..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .map(|b| char::from(*b))
            .collect();
        digits.parse().unwrap()
    }

    #[test]
    fn the_image_data_of_a_png_is_its_idat_chunks() {
        let rgba: Vec<u8> = (0..6u8).flat_map(|i| [i * 40, 200 - i * 30, 7, 255]).collect();
        let png = encode_png([3, 2], &rgba).unwrap();
        let data = idat(&png).unwrap();
        // A PNG made again of the same IHDR and that data reads back the same pixels.
        let ihdr_end = 8 + 12 + 13;
        let mut again = png[..ihdr_end].to_vec();
        again.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut chunk = b"IDAT".to_vec();
        chunk.extend_from_slice(&data);
        again.extend_from_slice(&chunk);
        again.extend_from_slice(&crc32(&chunk).to_be_bytes());
        again.extend_from_slice(&png[png.len() - 12..]);
        let read = image::load_from_memory(&again).unwrap().to_rgb8();
        assert_eq!(read.get_pixel(2, 1).0, [200, 50, 7]);
        assert_eq!(read.get_pixel(0, 0).0, [0, 200, 7]);
        assert!(idat(b"GIF89a").is_err());
        assert!(idat(&png[..20]).is_err(), "cut short");
    }

    /// The CRC of a PNG chunk.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for b in bytes {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn a_pdf_has_a_page_per_image_and_a_cross_reference_to_each_object() {
        let page = render_pages(&sheet()).unwrap().remove(0);
        let doc = pdf("持仓", &[page.clone(), page.clone(), page], &Palette::LIGHT).unwrap();
        assert!(doc.starts_with(b"%PDF-1.4\n") && doc.ends_with(b"%%EOF\n"));
        let text = text_of(&doc);
        assert!(
            text.contains("/Type /Pages /Kids [5 0 R 8 0 R 11 0 R] /Count 3"),
            "{}",
            &text[..300]
        );
        assert!(text.contains("/Title <FEFF63014ED3>"), "the title in UTF-16");
        assert!(text.contains("(1 / 3) Tj") && text.contains("(3 / 3) Tj"));
        assert_eq!(text.matches("/Subtype /Image").count(), 3);
        assert!(text.contains("/MediaBox [0 0 842 595]"));
        // Every object is where the cross-reference table says.
        let xref_at = number_at(&doc, rfind(&doc, b"startxref\n") + 10);
        let table = std::str::from_utf8(&doc[xref_at..]).unwrap();
        assert!(table.starts_with("xref\n0 14\n"), "{table}");
        for (n, line) in table.lines().skip(3).take(13).enumerate() {
            let offset: usize = line[..10].parse().unwrap();
            assert!(
                doc[offset..].starts_with(format!("{} 0 obj\n", n + 1).as_bytes()),
                "object {}",
                n + 1
            );
        }
        // Each stream is as long as it says: the last one, the last page's image.
        let data = rfind(&doc, b">>\nstream\n") + 10;
        let len = number_at(&doc, rfind(&doc[..data], b"/Length ") + 8);
        assert!(doc[data + len..].starts_with(b"\nendstream\nendobj\nxref"));
        assert!(pdf("x", &[], &Palette::LIGHT).is_err());
        assert_eq!(text_string("AB"), "<FEFF00410042>");
    }

    #[test]
    fn a_page_s_image_is_placed_at_its_size_inside_the_margin() {
        let image = Image {
            size: [4, 2],
            rgba: [255u8; 32].to_vec(),
        };
        let doc = pdf(
            "t",
            &[PageImage {
                image,
                width_pt: 400.0,
                height_pt: 200.0,
            }],
            &DARK,
        )
        .unwrap();
        let text = text_of(&doc);
        // The page in the window's background, the number in its hint colour.
        assert!(
            text.contains("q\n0.106 0.106 0.106 rg\n0 0 842 595 re\nf\nQ\n"),
            "{text}"
        );
        assert!(text.contains("BT\n0.588 0.588 0.588 rg\n/F1 8 Tf"), "{text}");
        assert_eq!(rgb_operands([255, 0, 51]), "1.000 0.000 0.200");
        assert!(
            text.contains(&format!(
                "400.000 0 0 200.000 28.000 {:.3} cm",
                PAGE_H - PAGE_MARGIN - 200.0
            )),
            "{text}"
        );
        assert!(text.contains("/Width 4 /Height 2 ") && text.contains("/Columns 4 >>"));
    }
}
