//! RGB histogram drawn as translucent filled curves.

use gpui::{Bounds, Hsla, IntoElement, PathBuilder, Pixels, canvas, point, prelude::*, px, rgb};
use rohditor_core::Histogram;
use rohditor_edit::CurveChannel;

/// Height of every bin relative to the highest. The outermost bins collect clipped pixels and
/// would flatten the rest, so they do not set the scale.
fn heights(bins: &[u64], peak: u64) -> Vec<f32> {
    bins.iter()
        .map(|&count| (count as f32 / peak.max(1) as f32).sqrt().min(1.0))
        .collect()
}

fn peak(histogram: &Histogram) -> u64 {
    [&histogram.red, &histogram.green, &histogram.blue]
        .into_iter()
        .flat_map(|bins| &bins[1..bins.len() - 1])
        .copied()
        .max()
        .unwrap_or(0)
}

/// How opaque a channel's filled histogram is: low, so the three show through each other.
const FILL_ALPHA: f32 = 112.0 / 255.0;

/// The colour of a channel's histogram and of its curve line, opaque.
pub fn channel_color(channel: CurveChannel) -> Hsla {
    match channel {
        CurveChannel::Red => rgb(0xd96066),
        CurveChannel::Green => rgb(0x6fbf73),
        CurveChannel::Blue => rgb(0x5f93e0),
    }
    .into()
}

pub fn histogram(histogram: Option<&Histogram>) -> impl IntoElement + use<> {
    channels(histogram, None).w_full().h(px(84.0))
}

/// The histogram filling its parent, behind what else it holds. With `only`, one channel's.
pub fn histogram_backdrop(
    histogram: Option<&Histogram>,
    only: Option<CurveChannel>,
) -> impl IntoElement + use<> {
    channels(histogram, only).absolute().size_full()
}

fn channels(histogram: Option<&Histogram>, only: Option<CurveChannel>) -> gpui::Canvas<()> {
    let channels: Vec<(Vec<f32>, Hsla)> = histogram
        .map(|histogram| {
            let peak = peak(histogram);
            [
                (CurveChannel::Red, &histogram.red),
                (CurveChannel::Green, &histogram.green),
                (CurveChannel::Blue, &histogram.blue),
            ]
            .into_iter()
            .filter(|(channel, _)| only.is_none_or(|only| only == *channel))
            .map(|(channel, bins)| {
                (
                    heights(bins, peak),
                    channel_color(channel).opacity(FILL_ALPHA),
                )
            })
            .collect()
        })
        .unwrap_or_default();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for (heights, color) in &channels {
                if let Some(path) = curve(bounds, heights) {
                    window.paint_path(path, *color);
                }
            }
        },
    )
}

fn curve(bounds: Bounds<Pixels>, heights: &[f32]) -> Option<gpui::Path<Pixels>> {
    let mut path = PathBuilder::fill();
    path.move_to(bounds.bottom_left());
    let step = bounds.size.width / (heights.len().max(2) - 1) as f32;
    for (index, height) in heights.iter().enumerate() {
        path.line_to(point(
            bounds.left() + step * index as f32,
            bounds.bottom() - bounds.size.height * *height,
        ));
    }
    path.line_to(bounds.bottom_right());
    path.close();
    path.build().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_bins_do_not_set_the_scale() {
        let mut histogram = Histogram::default();
        histogram.red[0] = 1_000_000;
        histogram.green[100] = 400;
        histogram.blue[101] = 100;
        let peak = peak(&histogram);
        assert_eq!(peak, 400);
        assert_eq!(heights(&histogram.red, peak)[0], 1.0);
        assert_eq!(heights(&histogram.blue, peak)[101], 0.5);
    }
}
