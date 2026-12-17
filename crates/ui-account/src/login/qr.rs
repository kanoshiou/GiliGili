use std::fmt::Write;

use image::RgbaImage;
use qrcode::{Color, EcLevel, QrCode};
use resvg::{tiny_skia, usvg};

pub(super) const BLUE: u32 = 0x52b2ff;
pub(super) const SIZE: u32 = 204;
const SCALE: u32 = 4;
const INK: &str = "#1e1f22";

pub(super) fn render(link: &str) -> Option<RgbaImage> {
    let code = QrCode::with_error_correction_level(link.as_bytes(), EcLevel::H).ok()?;
    let n = code.width();
    let unit = if (81..=88).contains(&n) {
        2.
    } else {
        176. / n as f32
    };
    let margin = (SIZE as f32 - n as f32 * unit) / 2.;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}">
        <rect width="100%" height="100%" fill="white"/>
        <g transform="translate({margin} {margin}) scale({unit})" fill="{INK}">
        <path d=""#
    );
    for y in 0..n {
        for x in 0..n {
            if (y < 7 && (x < 7 || x >= n - 7)) || (x < 7 && y >= n - 7) || code[(x, y)] == Color::Light
            {
                continue;
            }
            write!(svg, "M{x}.25 {y}h.5q.25 0 .25 .25v.5q0 .25 -.25 .25h-.5q-.25 0 -.25 -.25v-.5q0 -.25 .25 -.25Z").ok()?;
        }
    }
    svg.push_str(r#""/>"#);
    let slice = 1.5 / unit;
    for (x, y) in [(0, 0), (n - 7, 0), (0, n - 7)] {
        write!(
            svg,
            r##"<g transform="translate({x} {y})">
            <rect width="7" height="7" rx=".6"/>
            <rect x="1" y="1" width="5" height="5" rx=".3" fill="white"/>
            <rect x="5" y="2" width="{slice}" height="3" fill="#{BLUE:06x}"/>
            <rect x="2" y="2" width="3" height="3" rx=".2"/>
        </g>"##
        )
        .ok()?;
    }
    let logo = include_str!("../../../../logo.svg");

    write!(
        svg,
        r##"</g>

        <rect x="81" y="81" width="42" height="42" rx="13" fill="white"/>
        <rect x="84" y="84" width="36" height="36" rx="10" fill="#f2f3f5"/>
        <g transform="translate(80 80) scale({})">{logo}</g></svg>"##,
        44. / 1024.
    )
    .ok()?;
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let side = SIZE * SCALE;
    let mut pixels = tiny_skia::Pixmap::new(side, side)?;
    let transform = tiny_skia::Transform::from_scale(SCALE as f32, SCALE as f32);
    resvg::render(&tree, transform, &mut pixels.as_mut());
    RgbaImage::from_raw(side, side, pixels.take())
}
