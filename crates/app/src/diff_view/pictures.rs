//! A changed picture, before and after. Decoding can take a while and a small file can hold an
//! enormous picture, so it happens on another thread, within limits, and only as many pixels stay
//! as a window can show.

use std::io::Cursor;
use std::sync::Arc;

use cairn_repo::Sides;
use gpui::{
    AnyElement, Context, ImageSource, IntoElement, ParentElement, RenderImage, SharedString,
    Styled, Window, div, img, prelude::*, px,
};
use image::{Frame, ImageReader, Limits, RgbaImage};

use super::DiffView;
use super::states::bytes;
use crate::theme::ActivePalette;

/// The widest and highest a picture is kept, in its own pixels.
const KEPT: u32 = 2048;
/// The widest and highest one is decoded at all, and the memory that may take.
const MOST: u32 = 16_384;
const MOST_MEMORY: u64 = 512 * 1024 * 1024;

/// The squares behind what is transparent, so that neither black nor white disappears.
const SQUARE: u32 = 8;
const SQUARES: [u8; 2] = [0x9a, 0x86];

/// Beside each other from this width on, and else one below the other.
const BESIDE: f32 = 520.;

pub(super) struct Pictures {
    old: Option<Picture>,
    new: Option<Picture>,
}

struct Picture {
    /// `None` when it can't be decoded.
    image: Option<Arc<RenderImage>>,
    /// Its own width and height, which is more than is kept of a big one.
    size: (u32, u32),
    bytes: u64,
}

impl Pictures {
    /// Slow: not for the UI thread. `None` when neither side can be decoded.
    pub(super) fn decode(sides: &Sides) -> Option<Self> {
        let decode = |side: &Option<Arc<[u8]>>| side.as_deref().map(Picture::decode);
        let pictures = Self {
            old: decode(&sides.old),
            new: decode(&sides.new),
        };
        let any = pictures.images().next().is_some();
        any.then_some(pictures)
    }

    /// Every image GPUI may hold a copy of.
    pub(super) fn images(&self) -> impl Iterator<Item = &Arc<RenderImage>> {
        let sides = [&self.old, &self.new].into_iter().flatten();
        sides.filter_map(|picture| picture.image.as_ref())
    }
}

impl Picture {
    fn decode(content: &[u8]) -> Self {
        let decoded = decode(content);
        Self {
            size: decoded.as_ref().map_or((0, 0), |(size, _)| *size),
            image: decoded.map(|(_, image)| image),
            bytes: content.len() as u64,
        }
    }
}

fn decode(content: &[u8]) -> Option<((u32, u32), Arc<RenderImage>)> {
    let mut reader = ImageReader::new(Cursor::new(content))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MOST);
    limits.max_image_height = Some(MOST);
    limits.max_alloc = Some(MOST_MEMORY);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let size = (image.width(), image.height());
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    let image = if size.0.max(size.1) > KEPT {
        image.thumbnail(KEPT, KEPT)
    } else {
        image
    };
    let mut pixels = image.into_rgba8();
    lay_on_squares(&mut pixels);
    Some((size, Arc::new(RenderImage::new(vec![Frame::new(pixels)]))))
}

/// Paints the squares under every pixel one can see through, and turns the pixels into the order
/// GPUI has them in, blue first.
fn lay_on_squares(pixels: &mut RgbaImage) {
    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        let [red, green, blue, alpha] = pixel.0;
        let square = SQUARES[((x / SQUARE + y / SQUARE) % 2) as usize];
        let over = |colour: u8| {
            let (colour, square, alpha) = (u32::from(colour), u32::from(square), u32::from(alpha));
            ((colour * alpha + square * (255 - alpha)) / 255) as u8
        };
        pixel.0 = [over(blue), over(green), over(red), 255];
    }
}

impl DiffView {
    /// Both sides, or the only one there is.
    pub(super) fn pictures(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pictures = self.pictures.as_ref()?;
        let beside = self.settings.sidebar_width + self.settings.details_width;
        let width = window.viewport_size().width - px(beside);
        let several = pictures.old.is_some() && pictures.new.is_some();
        let sides = [
            (&pictures.old, if several { "Before" } else { "Deleted" }),
            (&pictures.new, if several { "After" } else { "Added" }),
        ];
        let panes = sides.into_iter().filter_map(|(picture, name)| {
            let picture = picture.as_ref()?;
            Some(self.picture(picture, name, cx))
        });
        let panes: Vec<_> = panes.collect();
        let button = self.whole_file(cx);
        Some(
            div()
                .debug_selector(|| "diff-pictures".to_owned())
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_4()
                .p_4()
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .flex()
                        .when(width < px(BESIDE), |this| this.flex_col())
                        .gap_4()
                        .children(panes),
                )
                .children(button)
                .into_any_element(),
        )
    }

    fn picture(&self, picture: &Picture, name: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let (width, height) = picture.size;
        let size = bytes(picture.bytes);
        let facts = match picture.image {
            Some(_) => format!("{width} \u{d7} {height} \u{b7} {size}"),
            None => size,
        };
        let shown = match picture.image.clone() {
            Some(image) => img(ImageSource::Render(image))
                .debug_selector(move || format!("diff-picture:{name}:{width}x{height}"))
                .max_w_full()
                .max_h_full()
                .into_any_element(),
            None => div()
                .text_color(palette.muted)
                .child("This one can't be shown.")
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .gap_2()
                    .child(name)
                    .child(
                        div()
                            .text_color(palette.muted)
                            .child(SharedString::from(facts)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(shown),
            )
            .into_any_element()
    }

    /// Takes these in place of the last ones, whose copies in graphics memory can go.
    pub(super) fn set_pictures(&mut self, pictures: Option<Pictures>, cx: &mut Context<Self>) {
        if let Some(last) = std::mem::replace(&mut self.pictures, pictures) {
            for image in last.images() {
                cx.drop_image(image.clone(), None);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};

    fn png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, height, Rgba(pixel))
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_big_picture_is_kept_smaller_and_still_told_by_its_own_size() {
        let picture = Picture::decode(&png(KEPT * 2, 10, [255, 0, 0, 255]));
        assert_eq!(picture.size, (KEPT * 2, 10));
        let kept = picture.image.unwrap().size(0);
        assert_eq!((kept.width.0, kept.height.0), (KEPT as i32, 5));
    }

    #[test]
    fn what_is_transparent_shows_squares_and_the_rest_its_own_colour() {
        let clear = Picture::decode(&png(SQUARE * 2, 1, [255, 255, 255, 0]));
        let clear = clear.image.unwrap();
        let pixels = clear.as_bytes(0).unwrap();
        let [one, other] = SQUARES;
        assert_eq!(pixels[..4], [one, one, one, 255]);
        assert_eq!(
            pixels[SQUARE as usize * 4..][..4],
            [other, other, other, 255]
        );

        let red = Picture::decode(&png(1, 1, [250, 20, 10, 255]));
        assert_eq!(red.image.unwrap().as_bytes(0).unwrap(), [10, 20, 250, 255]);
    }

    #[test]
    fn what_is_no_picture_or_claims_to_be_enormous_is_not_decoded() {
        // A header that says 60000 by 60000, as a file made to eat all memory would.
        let mut bomb = png(1, 1, [0; 4]);
        bomb[16..24].copy_from_slice(&[0, 0, 0xea, 0x60, 0, 0, 0xea, 0x60]);
        for content in [&b"no picture"[..], b"", &bomb] {
            assert!(Picture::decode(content).image.is_none());
        }
        let sides = Sides {
            old: None,
            new: Some(Arc::from(&b"no picture"[..])),
        };
        assert!(Pictures::decode(&sides).is_none());
    }
}
