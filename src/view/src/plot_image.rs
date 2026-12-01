//! Plot images: plot lanes drawn again off screen, for copying to the
//! clipboard or saving to a file.
//!
//! Lanes are drawn as SVG, laid out like the plot on screen: each lane has its
//! signal names (with the values at the cursor) above its own axes, grid, time
//! labels, lines and cursor. The SVG is saved as it is for a vector file, or
//! turned into a PNG by resvg. Nothing here touches the window, so it all runs
//! in the background.

use crate::axis_ticks;
use crate::plot_lanes::auto_value_range;
use gpui::{Hsla, Rgba};
use resvg::tiny_skia;
use resvg::usvg;
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

/// The image's colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Background {
    /// The plot's own dark colours.
    #[default]
    Dark,
    /// White, for documents and printing.
    White,
}

/// One signal in a lane.
#[derive(Clone, Debug)]
pub struct Trace {
    /// Its header text: name, unit and the value at the cursor.
    pub label: String,
    /// Its place in the lane, which picks its colour.
    pub position: usize,
    /// (time, value) points in time order, already thinned for the width.
    pub points: Vec<(f64, f64)>,
    /// Its latest sample at or before the cursor.
    pub cursor_marker: Option<(f64, f64)>,
}

/// One lane of the image.
#[derive(Clone, Debug)]
pub struct LaneImage {
    /// Height of the lane, header included.
    pub height: f32,
    pub traces: Vec<Trace>,
    /// The lane's Y range: typed in, or the automatic one.
    pub y_range: Option<(f64, f64)>,
    /// The Y range is automatic, so it is widened to the ticks around it.
    pub y_is_auto: bool,
    pub show_points: bool,
}

/// What to draw.
#[derive(Clone, Debug)]
pub struct PlotImage {
    /// Text above the lanes, if any.
    pub title: Option<String>,
    /// Width of the lanes.
    pub width: f32,
    pub lanes: Vec<LaneImage>,
    /// The time span every lane shows, in seconds.
    pub time_range: (f64, f64),
    pub cursor: Option<f64>,
    pub background: Background,
}

/// Space around the lanes.
const MARGIN: f32 = 8.0;
/// Space between lanes.
const LANE_GAP: f32 = 8.0;
/// Height of the title row.
const TITLE_HEIGHT: f32 = 26.0;
/// Space inside a lane's border.
const LANE_PAD: f32 = 8.0;
/// Height of one line of signal names.
const HEADER_LINE: f32 = 16.0;
/// Space around the plot area for the axis labels (as on screen).
pub const PLOT_PAD_LEFT: f32 = 36.0;
const PLOT_PAD_RIGHT: f32 = 4.0;
const PLOT_PAD_TOP: f32 = 4.0;
const PLOT_PAD_BOTTOM: f32 = 14.0;
/// Y ticks are at least this far apart (as on screen).
const Y_TICK_SPACING_PX: f32 = 40.0;
/// Rough width of a header character at 12 px, for wrapping signal names.
const HEADER_CHAR_PX: f32 = 6.6;
const FONT_FAMILY: &str = "Segoe UI";

/// Width of the plot area in a lane `width` wide.
pub fn chart_width(width: f32) -> f32 {
    (width - 2.0 * LANE_PAD - PLOT_PAD_LEFT - PLOT_PAD_RIGHT).max(1.0)
}

struct Colors {
    page: &'static str,
    lane: &'static str,
    lane_border: &'static str,
    axis: &'static str,
    grid: &'static str,
    label: &'static str,
    title: &'static str,
    cursor: &'static str,
}

impl Background {
    fn colors(self) -> Colors {
        match self {
            Background::Dark => Colors {
                page: "#0f0f10",
                lane: "#18181b",
                lane_border: "#27272a",
                axis: "#3f3f46",
                grid: "rgba(63,63,70,0.45)",
                label: "#a1a1aa",
                title: "#e4e4e7",
                cursor: "rgba(212,212,216,0.8)",
            },
            Background::White => Colors {
                page: "#ffffff",
                lane: "#ffffff",
                lane_border: "#d4d4d8",
                axis: "#71717a",
                grid: "rgba(161,161,170,0.35)",
                label: "#3f3f46",
                title: "#18181b",
                cursor: "rgba(63,63,70,0.8)",
            },
        }
    }

    /// The line colour of the signal at `position` in a lane. On white, the
    /// plot's colours are darkened so the light ones stay readable.
    fn trace_color(self, position: usize) -> String {
        let color: Hsla = crate::ui::views::chart_view::lane_color(position);
        let color = match self {
            Background::Dark => color,
            Background::White => Hsla { l: color.l.min(0.42), ..color },
        };
        let rgba = Rgba::from(color);
        let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b))
    }
}

/// Total height of the image.
pub fn image_height(image: &PlotImage) -> f32 {
    let title = if image.title.is_some() { TITLE_HEIGHT } else { 0.0 };
    let lanes: f32 = image.lanes.iter().map(|l| l.height).sum();
    let gaps = LANE_GAP * image.lanes.len().saturating_sub(1) as f32;
    2.0 * MARGIN + title + lanes + gaps
}

/// Draw the image as SVG.
pub fn to_svg(image: &PlotImage) -> String {
    let colors = image.background.colors();
    let width = image.width + 2.0 * MARGIN;
    let height = image_height(image);
    let mut svg = String::with_capacity(64 * 1024);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{FONT_FAMILY}, sans-serif">"#,
        w = num(width),
        h = num(height),
    );
    let _ = write!(svg, r#"<rect width="100%" height="100%" fill="{}"/>"#, colors.page);

    let mut y = MARGIN;
    if let Some(title) = &image.title {
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" font-size="14" font-weight="600" fill="{}">{}</text>"#,
            num(MARGIN + 2.0),
            num(y + 15.0),
            colors.title,
            escape(title),
        );
        y += TITLE_HEIGHT;
    }
    for (index, lane) in image.lanes.iter().enumerate() {
        draw_lane(&mut svg, image, lane, index, MARGIN, y, &colors);
        y += lane.height + LANE_GAP;
    }
    svg.push_str("</svg>");
    svg
}

/// Lay out header items left to right, wrapping at `width`. Returns each
/// item's (x offset, line) and the number of lines.
fn header_layout(traces: &[Trace], width: f32) -> (Vec<(f32, usize)>, usize) {
    let mut places = Vec::with_capacity(traces.len());
    let (mut x, mut line) = (0.0, 0);
    for trace in traces {
        let item = 12.0 + trace.label.chars().count() as f32 * HEADER_CHAR_PX;
        if x > 0.0 && x + item > width {
            x = 0.0;
            line += 1;
        }
        places.push((x, line));
        x += item + 12.0;
    }
    (places, if traces.is_empty() { 1 } else { line + 1 })
}

fn draw_lane(
    svg: &mut String,
    image: &PlotImage,
    lane: &LaneImage,
    index: usize,
    left: f32,
    top: f32,
    colors: &Colors,
) {
    let width = image.width;
    let _ = write!(
        svg,
        r#"<rect x="{}" y="{}" width="{}" height="{}" rx="8" fill="{}" stroke="{}"/>"#,
        num(left + 0.5),
        num(top + 0.5),
        num(width - 1.0),
        num(lane.height - 1.0),
        colors.lane,
        colors.lane_border,
    );

    // Header: a colour square and the label of each signal.
    let inner_left = left + LANE_PAD;
    let inner_width = width - 2.0 * LANE_PAD;
    let (places, lines) = header_layout(&lane.traces, inner_width);
    for (trace, (x, line)) in lane.traces.iter().zip(places) {
        let color = image.background.trace_color(trace.position);
        let x = inner_left + x;
        let line_top = top + LANE_PAD + line as f32 * HEADER_LINE;
        let _ = write!(
            svg,
            r#"<rect x="{}" y="{}" width="8" height="8" rx="2" fill="{color}"/><text x="{}" y="{}" font-size="12" fill="{color}">{}</text>"#,
            num(x),
            num(line_top + 4.0),
            num(x + 12.0),
            num(line_top + 12.0),
            escape(&trace.label),
        );
    }

    // Plot area.
    let body_top = top + LANE_PAD + lines as f32 * HEADER_LINE + 4.0;
    let body_bottom = top + lane.height - LANE_PAD - 4.0;
    let origin_x = inner_left + PLOT_PAD_LEFT;
    let origin_y = body_top + PLOT_PAD_TOP;
    let chart_w = chart_width(width);
    let chart_h = body_bottom - PLOT_PAD_BOTTOM - origin_y;
    let traces: Vec<&Trace> = lane.traces.iter().filter(|t| !t.points.is_empty()).collect();
    if chart_h < 8.0 || traces.is_empty() {
        return;
    }
    let Some((mut min_v, mut max_v)) = lane
        .y_range
        .or_else(|| auto_value_range(traces.iter().flat_map(|t| t.points.iter().map(|p| p.1))))
    else {
        return;
    };
    let y_step = axis_ticks::value_step(min_v, max_v, chart_h, Y_TICK_SPACING_PX);
    if lane.y_is_auto {
        (min_v, max_v) = axis_ticks::round_out(min_v, max_v, y_step);
    }
    let (min_t, max_t) = image.time_range;
    let t_range = (max_t - min_t).max(1e-9);
    let v_range = (max_v - min_v).max(1e-9);
    let to_x = |t: f64| origin_x + ((t - min_t) / t_range * chart_w as f64) as f32;
    let to_y = |v: f64| origin_y + ((max_v - v) / v_range * chart_h as f64) as f32;
    let x_axis_y = origin_y + chart_h;
    let plot_right = origin_x + chart_w;

    // Grid lines, then the axes.
    let y_values = axis_ticks::multiples(min_v, max_v, y_step);
    let y_decimals = axis_ticks::decimals_for(y_step);
    let x_ticks = axis_ticks::time_ticks(min_t, max_t, chart_w);
    let mut grid = String::new();
    for &v in &y_values {
        let y = to_y(v);
        let _ = write!(grid, "M{} {}H{}", num(origin_x), num(y), num(plot_right));
    }
    for &t in &x_ticks.values {
        let x = to_x(t);
        let _ = write!(grid, "M{} {}V{}", num(x), num(origin_y), num(x_axis_y));
    }
    let _ = write!(svg, r#"<path d="{grid}" stroke="{}" stroke-width="1" fill="none"/>"#, colors.grid);

    let mut axes = format!(
        "M{} {}V{}H{}",
        num(origin_x),
        num(origin_y),
        num(x_axis_y),
        num(plot_right)
    );
    for &v in &y_values {
        let _ = write!(axes, "M{} {}h4", num(origin_x - 4.0), num(to_y(v)));
    }
    for &t in &x_ticks.values {
        let _ = write!(axes, "M{} {}v4", num(to_x(t)), num(x_axis_y));
    }
    let _ = write!(svg, r#"<path d="{axes}" stroke="{}" stroke-width="1" fill="none"/>"#, colors.axis);

    // Tick labels.
    let _ = write!(svg, r#"<g font-size="10" fill="{}">"#, colors.label);
    for &v in &y_values {
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="end">{}</text>"#,
            num(origin_x - 6.0),
            num(to_y(v) + 3.5),
            axis_ticks::format_value(v, y_decimals),
        );
    }
    let right_edge = left + width;
    for &t in &x_ticks.values {
        let x = to_x(t);
        let text = axis_ticks::format_time(t, x_ticks.step);
        // A label centred on a tick near the right edge would run off the lane.
        if x + text.len() as f32 * 3.0 > right_edge {
            continue;
        }
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="middle">{}</text>"#,
            num(x),
            num(x_axis_y + 13.0),
            text
        );
    }
    svg.push_str("</g>");

    // Signal lines, kept inside the plot area.
    let clip = format!("lane{}", index);
    let _ = write!(
        svg,
        r#"<clipPath id="{clip}"><rect x="{}" y="{}" width="{}" height="{}"/></clipPath><g clip-path="url(#{clip})">"#,
        num(origin_x - 2.0),
        num(origin_y - 2.0),
        num(chart_w + 4.0),
        num(chart_h + 4.0),
    );
    for trace in &traces {
        let color = image.background.trace_color(trace.position);
        let mut points = String::with_capacity(trace.points.len() * 14);
        for &(t, v) in &trace.points {
            let _ = write!(points, "{},{} ", num(to_x(t)), num(to_y(v)));
        }
        let _ = write!(
            svg,
            r#"<polyline points="{}" fill="none" stroke="{color}" stroke-width="1" stroke-linejoin="round"/>"#,
            points.trim_end(),
        );
        if lane.show_points {
            let mut dots = String::new();
            for &(t, v) in &trace.points {
                let _ = write!(dots, "M{} {}h3v3h-3z", num(to_x(t) - 1.5), num(to_y(v) - 1.5));
            }
            let _ = write!(svg, r#"<path d="{dots}" fill="{color}"/>"#);
        }
    }

    // Cursor line, and a marker on each signal.
    if let Some(cursor) = image.cursor.filter(|c| *c >= min_t && *c <= max_t) {
        let x = to_x(cursor);
        let _ = write!(
            svg,
            r#"<path d="M{} {}V{}" stroke="{}" stroke-width="1"/>"#,
            num(x),
            num(origin_y),
            num(x_axis_y),
            colors.cursor
        );
        for trace in &traces {
            if let Some((t, v)) = trace.cursor_marker {
                let _ = write!(
                    svg,
                    r#"<rect x="{}" y="{}" width="4" height="4" fill="{}"/>"#,
                    num(to_x(t) - 2.0),
                    num(to_y(v) - 2.0),
                    image.background.trace_color(trace.position),
                );
            }
        }
    }
    svg.push_str("</g>");
}

/// A coordinate with at most two decimals.
fn num(value: f32) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 { "0".into() } else { rounded.to_string() }
}

/// Text made safe to put in SVG.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The fonts images are drawn with: Segoe UI, loaded once. When it can't be
/// found, every installed font is loaded instead (slower, but only once).
fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            let dir = std::env::var_os("WINDIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| "C:\\Windows".into())
                .join("Fonts");
            for file in ["segoeui.ttf", "seguisb.ttf"] {
                let _ = db.load_font_file(dir.join(file));
            }
            if db.is_empty() {
                db.load_system_fonts();
            }
            db.set_sans_serif_family(FONT_FAMILY);
            Arc::new(db)
        })
        .clone()
}

/// Draw SVG into pixels, `scale` pixels per SVG unit.
pub fn rasterize(svg: &str, scale: f32) -> Result<tiny_skia::Pixmap, String> {
    let options = usvg::Options { fontdb: fonts(), font_family: FONT_FAMILY.into(), ..Default::default() };
    let tree = usvg::Tree::from_str(svg, &options).map_err(|e| format!("Could not draw the plot: {}", e))?;
    let size = tree
        .size()
        .to_int_size()
        .scale_by(scale)
        .ok_or("The plot image is too small to draw")?;
    let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height()).ok_or("The plot image is too large to draw")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Ok(pixmap)
}

/// The pixels as a PNG file.
pub fn encode_png(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>, String> {
    pixmap.encode_png().map_err(|e| format!("Could not make the PNG: {}", e))
}

/// Put the image on the Windows clipboard, both as PNG (kept sharp by Office
/// and most newer apps) and as a plain bitmap (for everything else).
pub fn copy_to_clipboard(pixmap: &tiny_skia::Pixmap) -> Result<(), String> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::core::w;

    /// The standard device-independent bitmap format.
    const CF_DIB: u32 = 8;

    let png = encode_png(pixmap)?;
    let dib = to_dib(pixmap);

    // Another program may have the clipboard open for a moment.
    let mut opened = false;
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    if !opened {
        return Err("The clipboard is in use by another program; try again".into());
    }

    let put = |format: u32, bytes: &[u8]| -> Result<(), String> {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?;
            let target = GlobalLock(memory) as *mut u8;
            if target.is_null() {
                let _ = GlobalFree(Some(memory));
                return Err("Could not lock clipboard memory".into());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
            let _ = GlobalUnlock(memory);
            // Once set, the clipboard owns the memory.
            if let Err(e) = SetClipboardData(format, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(e.to_string());
            }
        }
        Ok(())
    };

    let result = (|| {
        unsafe { EmptyClipboard() }.map_err(|e| e.to_string())?;
        put(CF_DIB, &dib)?;
        let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        if png_format != 0 {
            put(png_format, &png)?;
        }
        Ok(())
    })();
    let _ = unsafe { CloseClipboard() };
    result.map_err(|e: String| format!("Could not copy to the clipboard: {}", e))
}

/// The pixels as a 32-bit bottom-up device-independent bitmap (header and
/// pixels, the clipboard's CF_DIB layout).
fn to_dib(pixmap: &tiny_skia::Pixmap) -> Vec<u8> {
    let (width, height) = (pixmap.width() as usize, pixmap.height() as usize);
    let mut dib = Vec::with_capacity(40 + width * height * 4);
    dib.extend_from_slice(&40u32.to_le_bytes()); // header size
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes()); // positive: bottom row first
    dib.extend_from_slice(&1u16.to_le_bytes()); // planes
    dib.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&((width * height * 4) as u32).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]); // resolution and palette: unused
    let data = pixmap.data(); // RGBA, top row first; the background makes it opaque
    for row in (0..height).rev() {
        for pixel in data[row * width * 4..(row + 1) * width * 4].chunks_exact(4) {
            dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    dib
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(background: Background) -> PlotImage {
        PlotImage {
            title: Some("drive <1>.blf".into()),
            width: 600.0,
            lanes: vec![
                LaneImage {
                    height: 200.0,
                    traces: vec![Trace {
                        label: "Speed [km/h] 12.5".into(),
                        position: 0,
                        points: vec![(0.0, 0.0), (1.0, 10.0), (2.0, 5.0)],
                        cursor_marker: Some((1.0, 10.0)),
                    }],
                    y_range: None,
                    y_is_auto: true,
                    show_points: true,
                },
                LaneImage {
                    height: 120.0,
                    traces: vec![Trace { label: "Empty (no data)".into(), position: 0, points: vec![], cursor_marker: None }],
                    y_range: Some((0.0, 1.0)),
                    y_is_auto: false,
                    show_points: false,
                },
            ],
            time_range: (0.0, 2.0),
            cursor: Some(1.2),
            background,
        }
    }

    #[test]
    fn svg_has_title_lanes_labels_and_cursor() {
        let svg = to_svg(&image(Background::Dark));
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
        assert!(svg.contains("drive &lt;1&gt;.blf"));
        assert!(svg.contains("Speed [km/h] 12.5"));
        assert!(svg.contains("Empty (no data)"));
        assert_eq!(svg.matches("<polyline").count(), 1);
        assert!(svg.contains("rgba(212,212,216,0.8)"), "cursor line");
        let height = image_height(&image(Background::Dark));
        assert_eq!(height, 2.0 * MARGIN + TITLE_HEIGHT + 200.0 + LANE_GAP + 120.0);
    }

    #[test]
    fn white_background_darkens_light_colours() {
        let svg = to_svg(&image(Background::White));
        assert!(svg.contains(r##"fill="#ffffff""##));
        assert_ne!(Background::White.trace_color(2), Background::Dark.trace_color(2));
    }

    #[test]
    fn header_wraps_long_lists() {
        let trace = |label: &str| Trace { label: label.into(), position: 0, points: vec![], cursor_marker: None };
        let traces = vec![trace("A_long_signal_name"), trace("Another_long_one"), trace("Third")];
        let (_, lines) = header_layout(&traces, 200.0);
        assert!(lines >= 2);
        let (_, lines) = header_layout(&traces, 2000.0);
        assert_eq!(lines, 1);
    }

    #[test]
    fn png_and_bitmap_have_the_image_size() {
        let svg = to_svg(&image(Background::White));
        let pixmap = rasterize(&svg, 1.5).unwrap();
        assert_eq!(pixmap.width(), ((600.0 + 2.0 * MARGIN) * 1.5f32).round() as u32);
        let png = encode_png(&pixmap).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let dib = to_dib(&pixmap);
        assert_eq!(dib.len(), 40 + (pixmap.width() * pixmap.height() * 4) as usize);
        // White background: the bottom-left pixel (first in the bitmap) is white.
        assert_eq!(&dib[40..44], &[255, 255, 255, 255]);
    }
}
