use std::{io::Read, num::NonZeroU32};

use app_core::danmaku::mask::{Coverage, Frame, Segment, Track};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use resvg::{
    tiny_skia::{Color, Pixmap, Transform},
    usvg::{self, ImageHrefResolver},
};

const SEGMENT_LIMIT: u64 = 8 * 1024 * 1024;
const SVG_PREFIX: &[u8] = b"data:image/svg+xml;base64,";
const WIDTH: usize = Coverage::WIDTH;
const HEIGHT: usize = Coverage::HEIGHT;

pub(super) fn parse_track(data: Vec<u8>, fps: NonZeroU32) -> Option<Track> {
    let (header, payload) = data.split_first_chunk::<16>()?;
    if !header.starts_with(b"MASK\0\0\0\x01\x02\0\0\0") {
        return None;
    }
    let count = u32::from_be_bytes(header[12..].try_into().ok()?) as usize;
    let table_size = count.checked_mul(16)?;
    let first_offset = header.len().checked_add(table_size)?;
    let mut starts = Vec::new();
    let mut offsets = Vec::new();
    for row in payload.get(..table_size)?.as_chunks::<16>().0 {
        let start = u64::from_be_bytes(row[..8].try_into().ok()?);
        let offset = usize::try_from(u64::from_be_bytes(row[8..].try_into().ok()?)).ok()?;
        if offset < first_offset
            || offset >= data.len()
            || starts.last().is_some_and(|last| *last >= start)
            || offsets.last().is_some_and(|last| *last >= offset)
        {
            return None;
        }
        starts.push(start);
        offsets.push(offset);
    }
    if starts.is_empty() {
        return None;
    }
    let decoder = MaskBytes {
        data,
        offsets,
        frame_period_ms: 1000_u64.div_ceil(u64::from(fps.get())),
    };
    Some(Track::new(starts, move |index, start, next| {
        decoder.segment(index, start, next)
    }))
}

struct MaskBytes {
    data: Vec<u8>,
    offsets: Vec<usize>,
    frame_period_ms: u64,
}

impl MaskBytes {
    fn segment(&self, index: usize, start: u64, next: Option<u64>) -> Option<Segment> {
        let offset = *self.offsets.get(index)?;
        let end_offset = self.offsets.get(index + 1).copied().unwrap_or(self.data.len());
        let mut bytes = Vec::new();
        GzDecoder::new(&self.data[offset..end_offset])
            .take(SEGMENT_LIMIT + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > SEGMENT_LIMIT {
            return None;
        }
        let mut bytes = bytes.as_slice();
        let mut frames: Vec<Frame> = Vec::new();
        let mut previous = None;
        let mut pixmap = Pixmap::new(WIDTH as u32, HEIGHT as u32)?;
        let options = usvg::Options {
            image_href_resolver: ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..usvg::Options::default()
        };
        let mut encoded = Vec::new();
        let mut svg = Vec::new();
        let end = next.unwrap_or(u64::MAX);
        while !bytes.is_empty() {
            let (header, data) = bytes.split_first_chunk::<12>()?;
            let length = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
            let position = u64::from_be_bytes(header[4..].try_into().ok()?);
            let (image, tail) = data.split_at_checked(length)?;
            let image = image.strip_prefix(SVG_PREFIX)?;
            if !(start..end).contains(&position) {
                return None;
            }
            bytes = tail;
            if let Some((last, previous_svg)) = previous.replace((position, image)) {
                if position < last {
                    return None;
                }
                if previous_svg == image {
                    continue;
                }
            }
            encoded.clear();
            encoded.extend(image.iter().copied().filter(|byte| !byte.is_ascii_whitespace()));
            svg.clear();
            STANDARD.decode_vec(&encoded, &mut svg).ok()?;
            let coverage = render_coverage(&svg, &options, &mut pixmap)?;
            if frames.last().is_some_and(|frame| frame.position == position) {
                frames.pop();
            }
            frames.push(Frame { position, coverage });
        }
        let (last, _) = previous?;
        let end = next.unwrap_or(last.saturating_add(self.frame_period_ms + 1));
        Some(Segment::new(frames, end))
    }
}

fn render_coverage(svg: &[u8], options: &usvg::Options<'_>, pixmap: &mut Pixmap) -> Option<Coverage> {
    let tree = usvg::Tree::from_data(svg, options).ok()?;
    let view = tree.size();
    pixmap.fill(Color::TRANSPARENT);
    resvg::render(
        &tree,
        Transform::from_scale(WIDTH as f32 / view.width(), HEIGHT as f32 / view.height()),
        &mut pixmap.as_mut(),
    );

    let mut rows = [0; HEIGHT];
    for (row, pixels) in rows.iter_mut().zip(pixmap.pixels().as_chunks::<WIDTH>().0) {
        for (x, pixel) in pixels.iter().enumerate() {
            if pixel.alpha() < 128 {
                *row |= 1 << x;
            }
        }
    }
    Some(Coverage::from_rows(rows))
}

#[cfg(test)]
mod tests {
    use std::{io::Write as _, time::Duration};

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    fn block(records: &[(u64, u32)]) -> Vec<u8> {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        for &(position, background_x) in records {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><rect x="{background_x}" width="50" height="100"/></svg>"#
            );
            let image = [SVG_PREFIX, STANDARD.encode(svg).as_bytes()].concat();
            gzip.write_all(&(image.len() as u32).to_be_bytes()).unwrap();
            gzip.write_all(&position.to_be_bytes()).unwrap();
            gzip.write_all(&image).unwrap();
        }
        gzip.finish().unwrap()
    }

    #[test]
    fn repeated_masks_share_coverage_without_losing_timestamps() {
        let decode = |records| {
            MaskBytes {
                data: block(records),
                offsets: vec![0],
                frame_period_ms: 40,
            }
            .segment(0, 0, None)
        };
        let segment = decode(&[(0, 0), (40, 0), (80, 0), (80, 50), (120, 50)]).unwrap();
        let at = |ms| segment.at(Duration::from_millis(ms)).unwrap();
        assert!(std::ptr::eq(at(0), at(79)));
        assert!(!at(79).overlaps([0., 0., 0.25, 1.]));
        assert!(at(80).overlaps([0., 0., 0.25, 1.]));
        assert!(std::ptr::eq(at(80), at(160)));
        assert!(segment.at(Duration::from_millis(161)).is_none());
        assert!(decode(&[(0, 0), (80, 0), (40, 50)]).is_none());
        assert!(decode(&[]).is_none());
    }

    #[test]
    fn samples_protected_regions_at_the_current_playback_position() {
        let first = block(&[(4, 0)]);
        let mut bytes = b"MASK\0\0\0\x01\x02\0\0\0\0\0\0\x02".to_vec();
        for value in [4, 48, 44, 48 + first.len() as u64] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        bytes.extend(first);
        bytes.extend(block(&[(44, 50)]));

        let at = Duration::from_millis;
        let track = parse_track(bytes, NonZeroU32::new(25).unwrap()).unwrap();
        let left = [0., 0.3, 0.4, 0.6];
        let right = [0.6, 0.3, 1., 0.6];
        assert_eq!(track.segments_near(at(0)), [None, Some(0)]);
        assert_eq!(track.segments_near(at(4)), [Some(0), Some(1)]);
        assert_eq!(track.segments_near(at(44)), [Some(1), None]);
        let first = track.segment(0).unwrap();
        let second = track.segment(1).unwrap();
        assert!(first.at(at(3)).is_none());
        assert!(!first.at(at(43)).unwrap().overlaps(left));
        assert!(first.at(at(43)).unwrap().overlaps(right));
        assert!(first.at(at(44)).is_none());
        assert!(second.at(at(44)).unwrap().overlaps(left));
        assert!(!second.at(at(44)).unwrap().overlaps(right));
        assert!(!second.at(at(44)).unwrap().overlaps([-1., 0., 0., 1.]));
        assert!(second.at(at(85)).is_none());
    }
}
