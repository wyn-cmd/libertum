//! Which parts of the window changed since the last frame (Libertum patch).
//!
//! Compares the layers of two frames item by item. Everything here errs towards too much: an item
//! that cannot be compared cheaply and exactly counts as changed, and its area is generous,
//! because an area that is missed leaves a stale patch on the screen.
use crate::core::alignment;
use crate::core::{Rectangle, Size};
use crate::graphics::{Image, Text};
use crate::layer::{Layer, Stack};
use crate::text;

/// Pixels added around every changed item, for snapping to whole pixels and smooth edges.
const MARGIN: f32 = 2.0;
/// Logical pixels added around changed text, at least: glyphs reach outside the measured box.
const INK: f32 = 8.0;
/// Two areas are joined when that repaints no more than this many unchanged pixels.
const JOIN: u64 = 10_000;
/// The most separate areas that are repainted.
const MAX_REGIONS: usize = 6;

/// The changed areas, in whole physical pixels inside a window of `size`.
#[derive(Debug)]
pub struct Regions {
    size: Size<u32>,
    scale: f32,
    areas: Vec<Rectangle<u32>>,
}

impl Regions {
    fn new(size: Size<u32>, scale: f32) -> Self {
        Self {
            size,
            scale,
            areas: Vec::new(),
        }
    }

    pub fn areas(&self) -> &[Rectangle<u32>] {
        &self.areas
    }

    /// Whether at most half of the window changed.
    pub fn is_small(&self) -> bool {
        let changed: u64 = self.areas.iter().map(area).sum();
        changed * 2 <= u64::from(self.size.width) * u64::from(self.size.height)
    }

    /// Adds the part of `bounds` (logical pixels) inside `clip`.
    fn add(&mut self, bounds: Rectangle, clip: Rectangle) {
        let (left, right) = self.span(
            (bounds.x, bounds.width),
            (clip.x, clip.width),
            self.size.width,
        );
        let (top, bottom) = self.span(
            (bounds.y, bounds.height),
            (clip.y, clip.height),
            self.size.height,
        );

        if left < right && top < bottom {
            self.join(Rectangle {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            });
        }
    }

    /// One axis of [`add`](Self::add): start and end in physical pixels. An edge that is not a
    /// number (an unbounded box) becomes the edge of the window.
    fn span(
        &self,
        item: (f32, f32),
        clip: (f32, f32),
        limit: u32,
    ) -> (u32, u32) {
        let edges = |(start, length): (f32, f32)| {
            let low = (start * self.scale - MARGIN).floor();
            let high = ((start + length) * self.scale + MARGIN).ceil();
            (
                if low.is_nan() { 0.0 } else { low },
                if high.is_nan() { f32::INFINITY } else { high },
            )
        };
        let (low, high) = edges(item);
        let (clip_low, clip_high) = edges(clip);
        let limit = limit as f32;

        (
            low.max(clip_low).clamp(0.0, limit) as u32,
            high.min(clip_high).clamp(0.0, limit) as u32,
        )
    }

    fn join(&mut self, mut new: Rectangle<u32>) {
        // Joining can bring the area close to another one, so look again until none is.
        // Areas that overlap are always joined: what is drawn in both would be blended twice.
        while let Some(index) = self.areas.iter().position(|old| {
            overlap(old, &new).is_some()
                || area(&union(old, &new)) <= area(old) + area(&new) + JOIN
        }) {
            new = union(&self.areas.swap_remove(index), &new);
        }

        self.areas.push(new);

        if self.areas.len() > MAX_REGIONS {
            let all = self.areas.drain(..).reduce(|a, b| union(&a, &b));
            self.areas.extend(all);
        }
    }
}

fn area(region: &Rectangle<u32>) -> u64 {
    u64::from(region.width) * u64::from(region.height)
}

fn union(a: &Rectangle<u32>, b: &Rectangle<u32>) -> Rectangle<u32> {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);

    Rectangle {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

/// The part two areas share, if any.
pub fn overlap(
    a: &Rectangle<u32>,
    b: &Rectangle<u32>,
) -> Option<Rectangle<u32>> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);

    (x < right && y < bottom).then(|| Rectangle {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

/// The parts of a layer to draw, in physical pixels: all of it inside the window, or only what
/// lies in the changed `areas`. Preparing and drawing must agree on this, layer by layer.
pub fn visible_parts(
    layer: Rectangle,
    window: Rectangle,
    scale: f32,
    areas: Option<&[Rectangle<u32>]>,
) -> Vec<Rectangle<u32>> {
    let Some(visible) = window
        .intersection(&(layer * scale))
        .and_then(Rectangle::snap)
    else {
        return Vec::new();
    };

    match areas {
        None => vec![visible],
        Some(areas) => areas
            .iter()
            .filter_map(|area| overlap(area, &visible))
            .collect(),
    }
}

/// The smallest box around all `parts`, in logical pixels.
pub fn around(parts: &[Rectangle<u32>], scale: f32) -> Option<Rectangle> {
    let all = parts.iter().copied().reduce(|a, b| union(&a, &b))?;

    Some(Rectangle {
        x: all.x as f32 / scale,
        y: all.y as f32 / scale,
        width: all.width as f32 / scale,
        height: all.height as f32 / scale,
    })
}

/// What changed between two frames, or `None` when the whole window has to be drawn.
pub fn between(
    previous: &Stack,
    current: &Stack,
    size: Size<u32>,
    scale: f32,
) -> Option<Regions> {
    let filled =
        |stack: &Stack| stack.iter().filter(|layer| !layer.is_empty()).count();

    // Layers have no identity: when one comes or goes there is no telling which.
    if filled(previous) != filled(current) {
        return None;
    }

    let mut regions = Regions::new(size, scale);
    let previous = previous.iter().filter(|layer| !layer.is_empty());
    let current = current.iter().filter(|layer| !layer.is_empty());

    for (old, new) in previous.zip(current) {
        compare_layers(old, new, &mut regions)?;

        // The window is drawn whole then: no need to know the rest. Usual while scrolling.
        if !regions.is_small() {
            return None;
        }
    }

    Some(regions)
}

fn compare_layers(
    old: &Layer,
    new: &Layer,
    regions: &mut Regions,
) -> Option<()> {
    let has_custom_drawing = |layer: &Layer| {
        !layer.triangles.is_empty() || !layer.primitives.is_empty()
    };

    if has_custom_drawing(old) || has_custom_drawing(new) {
        return None;
    }

    if old.bounds != new.bounds {
        regions.add(old.bounds, old.bounds);
        regions.add(new.bounds, new.bounds);
        return Some(());
    }

    let clip = new.bounds;

    if !old
        .quads
        .changes(&new.quads, |bounds| regions.add(bounds, clip))
    {
        regions.add(clip, clip);
        return Some(());
    }

    changes(&old.images, &new.images, same_image, |image| {
        regions.add(image.bounds(), clip);
    });

    if !old.text.is_empty() || !new.text.is_empty() {
        let (old, new) = (texts(&old.text)?, texts(&new.text)?);
        changes(
            &old,
            &new,
            |a, b| same_text(a, b),
            |text| {
                regions.add(text_bounds(text), clip);
            },
        );
    }

    Some(())
}

/// Calls `touch` with every item, old and new, that is not the same in both lists.
pub fn changes<T>(
    old: &[T],
    new: &[T],
    same: impl Fn(&T, &T) -> bool,
    mut touch: impl FnMut(&T),
) {
    if old.len() == new.len() {
        for (a, b) in old.iter().zip(new) {
            if !same(a, b) {
                touch(a);
                touch(b);
            }
        }
        return;
    }

    // Items came or went: what is alike at both ends keeps its place in the drawing order.
    let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| same(a, b))
        .count();

    old[..old.len() - end]
        .iter()
        .chain(&new[..new.len() - end])
        .for_each(&mut touch);
}

fn same_image(a: &Image, b: &Image) -> bool {
    match (a, b) {
        #[cfg(feature = "image")]
        (
            Image::Raster {
                image: a,
                bounds: a_bounds,
                clip_bounds: a_clip,
            },
            Image::Raster {
                image: b,
                bounds: b_bounds,
                clip_bounds: b_clip,
            },
        ) => {
            // By id: comparing handles compares their pixels.
            a.handle.id() == b.handle.id()
                && a.filter_method == b.filter_method
                && a.rotation == b.rotation
                && a.border_radius == b.border_radius
                && a.opacity == b.opacity
                && a.snap == b.snap
                && a_bounds == b_bounds
                && a_clip == b_clip
        }
        #[cfg(feature = "svg")]
        (
            Image::Vector {
                svg: a,
                bounds: a_bounds,
                clip_bounds: a_clip,
            },
            Image::Vector {
                svg: b,
                bounds: b_bounds,
                clip_bounds: b_clip,
            },
        ) => {
            a.handle.id() == b.handle.id()
                && a.color == b.color
                && a.rotation == b.rotation
                && a.opacity == b.opacity
                && a_bounds == b_bounds
                && a_clip == b_clip
        }
        _ => false,
    }
}

/// Whether two frames show the same text in the same places. False when that cannot be told.
pub fn same_texts(previous: &Stack, current: &Stack) -> bool {
    let mut previous = previous.iter().filter(|layer| !layer.text.is_empty());
    let mut current = current.iter().filter(|layer| !layer.text.is_empty());

    loop {
        let (old, new) = match (previous.next(), current.next()) {
            (None, None) => return true,
            (Some(old), Some(new)) => (old, new),
            _ => return false,
        };

        // The number of groups counts too: each is prepared by itself.
        if old.bounds != new.bounds || old.text.len() != new.text.len() {
            return false;
        }

        if !is_identity_batch(&old.text) || !is_identity_batch(&new.text) {
            return false;
        }

        let mut old_it = batch_texts(&old.text);
        let mut new_it = batch_texts(&new.text);
        loop {
            match (old_it.next(), new_it.next()) {
                (None, None) => break,
                (Some(a), Some(b)) if same_text(a, b) => {}
                _ => return false,
            }
        }
    }
}

/// Whether every item in `batch` is a group with the identity transformation.
fn is_identity_batch(batch: &text::Batch) -> bool {
    batch.iter().all(|item| {
        matches!(
            item,
            text::Item::Group { transformation, .. }
                if *transformation == crate::core::Transformation::IDENTITY
        )
    })
}

/// Iterates the texts of an identity-transformed batch in drawing order without allocating.
fn batch_texts(batch: &text::Batch) -> impl Iterator<Item = &Text> {
    batch.iter().flat_map(|item| match item {
        text::Item::Group { text, .. } => text.iter(),
        _ => [].iter(),
    })
}

/// The texts of a layer in drawing order, or `None` if some belong to a canvas.
fn texts(batch: &text::Batch) -> Option<Vec<&Text>> {
    let mut all = Vec::new();

    for item in batch {
        match item {
            text::Item::Group {
                transformation,
                text,
            } if *transformation == crate::core::Transformation::IDENTITY => {
                all.extend(text);
            }
            _ => return None,
        }
    }

    Some(all)
}

fn same_text(a: &Text, b: &Text) -> bool {
    match (a, b) {
        (
            Text::Paragraph {
                paragraph: a,
                position: a_position,
                color: a_color,
                clip_bounds: a_clip,
                transformation: a_transformation,
            },
            Text::Paragraph {
                paragraph: b,
                position: b_position,
                color: b_color,
                clip_bounds: b_clip,
                transformation: b_transformation,
            },
        ) => {
            // Two paragraphs are equal to Iced when their font and size are, whatever they
            // say. Only the very same allocation is known to be unchanged: a paragraph with
            // weak references to it is never changed in place.
            a_position == b_position
                && a_color == b_color
                && a_clip == b_clip
                && a_transformation == b_transformation
                && a.upgrade()
                    .zip(b.upgrade())
                    .is_some_and(|(a, b)| std::ptr::eq(a.buffer(), b.buffer()))
        }
        (Text::Cached { .. }, Text::Cached { .. }) => a == b,
        // Editors and raw text: always drawn again.
        _ => false,
    }
}

/// Where a text may leave ink, in logical pixels.
fn text_bounds(text: &Text) -> Rectangle {
    match text {
        Text::Cached {
            bounds,
            line_height,
            align_y,
            clip_bounds,
            ..
        } => {
            // The position is the anchor of the alignment, not the left edge, and the width is
            // only known once the text is shaped: take the whole width it may be seen in.
            let above = match align_y {
                alignment::Vertical::Top => 0.0,
                alignment::Vertical::Center => bounds.height / 2.0,
                alignment::Vertical::Bottom => bounds.height,
            };
            let extra = line_height.0 + INK;

            Rectangle {
                x: clip_bounds.x,
                y: bounds.y - above - extra,
                width: clip_bounds.width,
                height: bounds.height + 2.0 * extra,
            }
        }
        Text::Paragraph {
            paragraph,
            position,
            transformation,
            ..
        } => {
            // Large text reaches further: half a line, or that of a few lines at most.
            let ink = (paragraph.min_bounds.height.min(64.0) / 2.0).max(INK);

            Rectangle::new(*position, paragraph.min_bounds).expand(ink)
                * *transformation
        }
        Text::Editor {
            editor,
            position,
            transformation,
            ..
        } => {
            Rectangle::new(*position, editor.bounds).expand(INK)
                * *transformation
        }
        Text::Raw { .. } => Rectangle::INFINITE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Background, Color, Point, Transformation, renderer};

    const SIZE: Size<u32> = Size {
        width: 1000,
        height: 800,
    };

    fn window() -> Rectangle {
        Rectangle::with_size(Size::new(1000.0, 800.0))
    }

    fn stack(draw: impl FnOnce(&mut Layer)) -> Stack {
        let mut stack = Stack::new();
        stack.reset(window());
        draw(stack.current_mut().0);
        stack.merge();
        stack
    }

    fn quad(layer: &mut Layer, x: f32, y: f32, color: Color) {
        layer.draw_quad(
            renderer::Quad {
                bounds: Rectangle::new(Point::new(x, y), Size::new(20.0, 10.0)),
                ..renderer::Quad::default()
            },
            Background::Color(color),
            Transformation::IDENTITY,
        );
    }

    fn text(
        content: &str,
        x: f32,
        align_x: crate::core::text::Alignment,
    ) -> Text {
        Text::Cached {
            content: content.to_owned(),
            bounds: Rectangle::new(
                Point::new(x, 100.0),
                Size::new(200.0, 20.0),
            ),
            color: Color::BLACK,
            size: 14.0.into(),
            line_height: 18.0.into(),
            font: crate::core::Font::DEFAULT,
            align_x,
            align_y: alignment::Vertical::Top,
            shaping: crate::core::text::Shaping::Advanced,
            clip_bounds: window(),
        }
    }

    fn covers(regions: &Regions, x: u32, y: u32) -> bool {
        regions.areas().iter().any(|a| {
            x >= a.x && x < a.x + a.width && y >= a.y && y < a.y + a.height
        })
    }

    #[test]
    fn the_same_frame_twice_changes_nothing() {
        let frame = || stack(|l| quad(l, 10.0, 10.0, Color::BLACK));
        let regions =
            between(&frame(), &frame(), SIZE, 1.0).expect("comparable");
        assert!(regions.areas().is_empty());
    }

    #[test]
    fn a_moved_quad_repaints_where_it_was_and_where_it_is() {
        let a = stack(|l| quad(l, 10.0, 10.0, Color::BLACK));
        let b = stack(|l| quad(l, 700.0, 600.0, Color::BLACK));
        let regions = between(&a, &b, SIZE, 1.0).expect("comparable");
        assert!(covers(&regions, 15, 15) && covers(&regions, 710, 605));
        assert!(!covers(&regions, 400, 300));
        assert!(regions.is_small());
    }

    #[test]
    fn a_quad_that_goes_leaves_the_ones_after_it_alone() {
        let a = stack(|l| {
            quad(l, 10.0, 10.0, Color::BLACK);
            quad(l, 300.0, 300.0, Color::BLACK);
            quad(l, 700.0, 600.0, Color::WHITE);
        });
        let b = stack(|l| {
            quad(l, 10.0, 10.0, Color::BLACK);
            quad(l, 700.0, 600.0, Color::WHITE);
        });
        let regions = between(&a, &b, SIZE, 1.0).expect("comparable");
        assert!(covers(&regions, 310, 305));
        assert!(!covers(&regions, 15, 15) && !covers(&regions, 710, 605));
    }

    #[test]
    fn areas_follow_the_scale_factor() {
        let a = stack(|l| quad(l, 100.0, 100.0, Color::BLACK));
        let b = stack(|l| quad(l, 100.0, 100.0, Color::WHITE));
        let regions = between(&a, &b, SIZE, 2.0).expect("comparable");
        assert!(covers(&regions, 200, 200) && covers(&regions, 239, 219));
        assert!(!covers(&regions, 110, 110));
    }

    #[test]
    fn centred_text_repaints_to_the_left_of_its_anchor() {
        use crate::core::text::Alignment;
        let frame = |content: &str| {
            let text = text(content, 500.0, Alignment::Center);
            stack(|l| l.draw_text_group(vec![text], Transformation::IDENTITY))
        };
        let regions = between(&frame("one"), &frame("two"), SIZE, 1.0)
            .expect("comparable");
        assert!(covers(&regions, 420, 110) && covers(&regions, 580, 110));
        assert!(!covers(&regions, 500, 400));
    }

    #[test]
    fn text_is_the_same_only_with_its_words_place_and_layer() {
        use crate::core::text::Alignment::Left;
        let frame = |content: &str, x: f32| {
            let text = text(content, x, Left);
            stack(|l| l.draw_text_group(vec![text], Transformation::IDENTITY))
        };
        let empty = || stack(|l| quad(l, 10.0, 10.0, Color::BLACK));
        assert!(same_texts(&frame("one", 5.0), &frame("one", 5.0)));
        assert!(!same_texts(&frame("one", 5.0), &frame("two", 5.0)));
        assert!(!same_texts(&frame("one", 5.0), &frame("one", 6.0)));
        assert!(!same_texts(&frame("one", 5.0), &empty()));
        assert!(!same_texts(&empty(), &frame("one", 5.0)));
        assert!(same_texts(&empty(), &empty()));
    }

    #[test]
    fn a_layer_that_comes_or_goes_redraws_everything() {
        let a = stack(|l| quad(l, 10.0, 10.0, Color::BLACK));
        let mut b = stack(|l| quad(l, 10.0, 10.0, Color::BLACK));
        b.push_clip(Rectangle::new(Point::ORIGIN, Size::new(50.0, 50.0)));
        quad(b.current_mut().0, 5.0, 5.0, Color::WHITE);
        b.pop_clip();
        assert!(between(&a, &b, SIZE, 1.0).is_none());
    }

    #[test]
    fn unbounded_boxes_cover_the_window_instead_of_nothing() {
        let mut regions = Regions::new(SIZE, 1.5);
        regions.add(Rectangle::INFINITE, Rectangle::INFINITE);
        assert!(covers(&regions, 0, 0) && covers(&regions, 999, 799));
        assert!(!regions.is_small());
    }

    #[test]
    fn areas_never_overlap() {
        let mut regions = Regions::new(SIZE, 1.0);
        // A cross: joining the two bars costs far more than `JOIN`.
        regions.add(
            Rectangle::new(Point::new(0.0, 400.0), Size::new(1000.0, 9.0)),
            window(),
        );
        regions.add(
            Rectangle::new(Point::new(500.0, 0.0), Size::new(9.0, 800.0)),
            window(),
        );
        for (i, a) in regions.areas().iter().enumerate() {
            for b in &regions.areas()[i + 1..] {
                assert!(overlap(a, b).is_none());
            }
        }
    }

    #[test]
    fn many_areas_are_joined_without_losing_any() {
        let mut regions = Regions::new(SIZE, 1.0);
        let spots: Vec<_> = (0..12)
            .map(|i| ((i % 4) as f32 * 240.0, (i / 4) as f32 * 260.0))
            .collect();
        for &(x, y) in &spots {
            regions.add(
                Rectangle::new(Point::new(x, y), Size::new(9.0, 9.0)),
                window(),
            );
        }
        assert!(regions.areas().len() <= MAX_REGIONS);
        for &(x, y) in &spots {
            assert!(covers(&regions, x as u32 + 4, y as u32 + 4));
        }
    }
}
