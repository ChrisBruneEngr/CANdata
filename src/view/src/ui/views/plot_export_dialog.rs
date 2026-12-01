//! Plot images from the UI: the lane right-click menu (Copy lane image, Save
//! lane image...) and the File → Export Plot... dialog. Drawing is in
//! `crate::plot_image`; this file gathers what is on screen and sends the
//! image to the clipboard or a file in the background.

use crate::app::CanDataApp;
use crate::plot_image::{self, Background, LaneImage, PlotImage, Trace};
use crate::ui::theme::{colors, spacing};
use gpui::prelude::*;
use gpui::*;

/// Lane size used when the plot has not been laid out on screen yet.
const FALLBACK_WIDTH: f32 = 1200.0;
const FALLBACK_LANE_HEIGHT: f32 = 240.0;
/// A right-click that moves less than this opens the lane menu; more is a pan.
const CLICK_SLOP_PX: f32 = 4.0;

/// The dialog's choices (kept between exports) and the lane menu.
#[derive(Default)]
pub struct PlotExportState {
    pub open: bool,
    /// Save to a file instead of copying to the clipboard.
    pub to_file: bool,
    /// Only the selected lane instead of all of them.
    pub selected_lane_only: bool,
    /// Also used by the lane menu.
    pub background: Background,
    /// Put the log's file name above the lanes.
    pub title: bool,
    pub error: Option<String>,
    /// An image is being made; another can't start until it is done.
    pub busy: bool,
    pub focus: Option<FocusHandle>,
    /// Where a right-click on a lane started: lane and window position.
    pub right_down: Option<(usize, Point<Pixels>)>,
    /// The open lane menu: lane and window position.
    pub lane_menu: Option<(usize, Point<Pixels>)>,
}

/// Where an image goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    Clipboard,
    File,
}

/// A right button press on lane `lane`. Panning still happens; the menu opens
/// only if the button comes up without the mouse moving.
pub fn lane_right_down(app: &mut CanDataApp, lane: usize, position: Point<Pixels>) {
    app.plot_export.right_down = Some((lane, position));
}

/// The right button came up over the plot: open the lane menu if it was a click.
pub fn plot_right_up(app: &mut CanDataApp, position: Point<Pixels>) {
    if let Some((lane, start)) = app.plot_export.right_down.take() {
        let moved = (f32::from(position.x - start.x)).hypot(f32::from(position.y - start.y));
        if moved < CLICK_SLOP_PX {
            app.plot_export.lane_menu = Some((lane, position));
        }
    }
}

/// Open the Export Plot dialog.
pub fn open(app: &mut CanDataApp, window: &mut Window, cx: &mut Context<CanDataApp>) {
    if app.plot_export.busy {
        app.status_msg = "A plot image is still being made".into();
        cx.notify();
        return;
    }
    let focus = app.plot_export.focus.get_or_insert_with(|| cx.focus_handle()).clone();
    window.focus(&focus, cx);
    app.plot_export.open = true;
    app.plot_export.error = None;
    cx.notify();
}

/// The file name of the log, for the title and the default file name.
fn log_name(app: &CanDataApp) -> Option<String> {
    app.current_file_name.as_deref().map(|name| {
        std::path::Path::new(name)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.to_string())
    })
}

/// Gather lanes `lanes` of the plot window on screen, as they are shown:
/// the zoom window, Y ranges, cursor and its values, and on-screen sizes.
fn snapshot(app: &CanDataApp, lanes: &[usize], title: bool, background: Background) -> Result<PlotImage, String> {
    let (min_t, max_t) = crate::ui::views::chart_view::visible_time_range(app)
        .ok_or("Nothing is plotted yet; add a signal to a lane first")?;
    let t_range = (max_t - min_t).max(1e-9);
    // Lanes alternate with dividers in the plot's scroll area.
    let on_screen = |lane: usize| app.plot_scroll_handle.bounds_for_item(lane * 2);
    let width = lanes
        .first()
        .and_then(|&lane| on_screen(lane))
        .map(|b| f32::from(b.size.width))
        .filter(|w| *w > 100.0)
        .unwrap_or(FALLBACK_WIDTH);
    let columns = plot_image::chart_width(width).ceil() as usize;

    let mut images = Vec::with_capacity(lanes.len());
    for &index in lanes {
        let lane = app.plot_lanes.lanes.get(index).ok_or("That lane no longer exists")?;
        let height = on_screen(index)
            .map(|b| f32::from(b.size.height))
            .filter(|h| *h > 40.0)
            .unwrap_or(FALLBACK_LANE_HEIGHT);
        let traces = lane
            .signals
            .iter()
            .enumerate()
            .map(|(position, signal_id)| {
                let name = signal_id.split(':').last().unwrap_or(signal_id);
                let series = app.plot_data.iter().find(|s| &s.name == signal_id);
                let label = match series {
                    Some(s) => super::plot_sidebar::signal_label(name, s.unit.as_deref().unwrap_or("")),
                    None => format!("{} (no data)", name),
                };
                let label = match app.plot_cursor_values.get(signal_id) {
                    Some(value) => format!("{} {}", label, value),
                    None => label,
                };
                let points = series
                    .map(|s| {
                        crate::ui::views::chart_view::downsample_for_display(&s.points, min_t, t_range, columns)
                            .iter()
                            .map(|p| (p.time, p.value))
                            .collect()
                    })
                    .unwrap_or_default();
                let cursor_marker = app.plot_cursor_time.zip(series).and_then(|(cursor, s)| {
                    let i = s.points.partition_point(|p| p.time <= cursor);
                    i.checked_sub(1).and_then(|i| s.points.get(i)).map(|p| (p.time, p.value))
                });
                Trace { label, position, points, cursor_marker }
            })
            .collect();
        images.push(LaneImage {
            height,
            traces,
            y_range: lane.y_range.or(lane.auto_y_range),
            y_is_auto: lane.y_range.is_none(),
            show_points: lane.show_points,
        });
    }
    if images.iter().all(|l| l.traces.iter().all(|t| t.points.is_empty())) {
        return Err("There is no plotted data to draw in that range".into());
    }
    Ok(PlotImage {
        title: if title { log_name(app) } else { None },
        width,
        lanes: images,
        time_range: (min_t, max_t),
        cursor: app.plot_cursor_time,
        background,
    })
}

/// Make the image in the background and copy or save it. `what` names it in
/// the status bar and the default file name ("lane 2", "plot").
fn export(
    app: &mut CanDataApp,
    image: PlotImage,
    destination: Destination,
    what: String,
    scale: f32,
    cx: &mut Context<CanDataApp>,
) {
    app.plot_export.busy = true;
    let default_name = format!(
        "{}_{}.png",
        log_name(app)
            .as_deref()
            .and_then(|n| std::path::Path::new(n).file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "plot".into()),
        what.replace(' ', "")
    );
    app.status_msg = format!("⏳ Drawing {}...", what).into();
    cx.notify();

    cx.spawn(async move |this, cx| {
        let finish = |message: String, cx: &mut AsyncApp| {
            if let Some(entity) = this.upgrade() {
                entity.update(cx, |app, cx| {
                    app.plot_export.busy = false;
                    app.status_msg = message.into();
                    cx.notify();
                });
            }
        };

        let message = match destination {
            Destination::Clipboard => {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let pixmap = plot_image::rasterize(&plot_image::to_svg(&image), scale)?;
                        plot_image::copy_to_clipboard(&pixmap)?;
                        Ok::<_, String>((pixmap.width(), pixmap.height()))
                    })
                    .await;
                match result {
                    Ok((w, h)) => format!("Copied {} image ({}×{}) to the clipboard", what, w, h),
                    Err(e) => format!("❌ {}", e),
                }
            }
            Destination::File => {
                let file = rfd::AsyncFileDialog::new()
                    .set_title("Save Plot Image")
                    .add_filter("PNG image", &["png"])
                    .add_filter("SVG image (vector)", &["svg"])
                    .set_file_name(&default_name)
                    .save_file()
                    .await;
                let Some(file) = file else {
                    finish("Plot image not saved".into(), cx);
                    return;
                };
                let dest = file.path().to_owned();
                let dest_for_write = dest.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let svg = plot_image::to_svg(&image);
                        let is_svg = dest_for_write
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
                        let bytes = if is_svg {
                            svg.into_bytes()
                        } else {
                            plot_image::encode_png(&plot_image::rasterize(&svg, scale)?)?
                        };
                        std::fs::write(&dest_for_write, bytes).map_err(|e| e.to_string())
                    })
                    .await;
                match result {
                    Ok(()) => format!("Saved {} image to {}", what, dest.display()),
                    Err(e) => format!("❌ Could not save the plot image: {}", e),
                }
            }
        };
        finish(message, cx);
    })
    .detach();
}

/// Copy or save one lane from its right-click menu, with no title.
fn export_lane(app: &mut CanDataApp, lane: usize, destination: Destination, window: &Window, cx: &mut Context<CanDataApp>) {
    app.plot_export.lane_menu = None;
    if app.plot_export.busy {
        app.status_msg = "A plot image is still being made".into();
        cx.notify();
        return;
    }
    match snapshot(app, &[lane], false, app.plot_export.background) {
        Ok(image) => export(app, image, destination, format!("lane {}", lane + 1), window.scale_factor(), cx),
        Err(e) => {
            app.status_msg = e.into();
            cx.notify();
        }
    }
}

/// Export from the dialog with its choices.
fn export_from_dialog(app: &mut CanDataApp, window: &Window, cx: &mut Context<CanDataApp>) {
    let state = &app.plot_export;
    if state.busy {
        return;
    }
    let (lanes, what) = if state.selected_lane_only {
        let selected = app.plot_lanes.selected;
        (vec![selected], format!("lane {}", selected + 1))
    } else {
        ((0..app.plot_lanes.lanes.len()).collect(), "plot".to_string())
    };
    let destination = if state.to_file { Destination::File } else { Destination::Clipboard };
    match snapshot(app, &lanes, state.title, state.background) {
        Ok(image) => {
            app.plot_export.open = false;
            export(app, image, destination, what, window.scale_factor(), cx);
        }
        Err(e) => {
            app.plot_export.error = Some(e);
            cx.notify();
        }
    }
}

/// The lane right-click menu, while it is open.
pub fn render_lane_menu(app: &CanDataApp, cx: &mut Context<CanDataApp>) -> Option<AnyElement> {
    let (lane, position) = app.plot_export.lane_menu?;
    let item = |id: &'static str, label: &'static str, destination: Destination, cx: &mut Context<CanDataApp>| {
        div()
            .id(id)
            .px_3()
            .py_1()
            .text_xs()
            .text_color(colors::TEXT_PRIMARY)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x45475a)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                export_lane(this, lane, destination, window, cx);
            }))
            .child(label)
    };
    let menu = div()
        .w(px(170.))
        .py_1()
        .bg(rgb(0x313244))
        .border_1()
        .border_color(rgb(0x45475a))
        .rounded(px(6.))
        .shadow_lg()
        .child(item("lane-copy-image", "Copy lane image", Destination::Clipboard, cx))
        .child(item("lane-save-image", "Save lane image...", Destination::File, cx));
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Any click outside the menu closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.plot_export.lane_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.plot_export.lane_menu = None;
                    cx.notify();
                }),
            )
            .child(deferred(anchored().position(position).snap_to_window().child(menu)))
            .into_any_element(),
    )
}

/// A button in a group of choices; the chosen one is highlighted.
fn choice(
    id: &'static str,
    label: &'static str,
    chosen: bool,
    on_click: impl Fn(&mut CanDataApp) + 'static,
    cx: &mut Context<CanDataApp>,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py(px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(if chosen { rgb(0x3b82f6) } else { rgb(0x3f3f46) })
        .when(chosen, |el| el.bg(rgb(0x1e3a5f)))
        .text_xs()
        .text_color(colors::TEXT_PRIMARY)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x27272a)))
        .on_click(cx.listener(move |this, _, _, cx| {
            on_click(this);
            this.plot_export.error = None;
            cx.notify();
        }))
        .child(label)
}

/// A labelled row of the dialog.
fn row(label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().w(px(90.)).flex_none().text_xs().text_color(colors::TEXT_MUTED).child(label))
}

fn button(id: &'static str, label: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded(px(4.))
        .cursor_pointer()
        .text_xs()
        .text_color(rgb(0xffffff))
        .bg(if primary { rgb(0x2563eb) } else { rgb(0x3f3f46) })
        .hover(move |s| s.bg(if primary { rgb(0x3b82f6) } else { rgb(0x52525b) }))
        .child(label)
}

/// The Export Plot dialog over the whole window, while it is open.
pub fn render_plot_export_dialog(app: &CanDataApp, cx: &mut Context<CanDataApp>) -> Option<AnyElement> {
    let state = &app.plot_export;
    if !state.open {
        return None;
    }
    let selected = app.plot_lanes.selected + 1;

    let card = div()
        .id("plot-export-card")
        .w(px(460.))
        .bg(colors::BG_ELEVATED)
        .border_1()
        .border_color(colors::BORDER_DEFAULT)
        .rounded(px(8.))
        .shadow_lg()
        .flex()
        .flex_col()
        .p(spacing::LG)
        .gap(spacing::MD)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors::TEXT_PRIMARY)
                .child("Export Plot"),
        )
        .child(
            row("Send to")
                .child(choice("plot-to-clipboard", "Clipboard", !state.to_file, |a| a.plot_export.to_file = false, cx))
                .child(choice("plot-to-file", "File (PNG or SVG)", state.to_file, |a| a.plot_export.to_file = true, cx)),
        )
        .child(
            row("Lanes")
                .child(choice("plot-all-lanes", "All lanes", !state.selected_lane_only, |a| {
                    a.plot_export.selected_lane_only = false
                }, cx))
                .child(choice("plot-one-lane", "Selected lane", state.selected_lane_only, |a| {
                    a.plot_export.selected_lane_only = true
                }, cx))
                .when(state.selected_lane_only, |el| {
                    el.child(div().text_xs().text_color(colors::TEXT_MUTED).child(format!("(lane {})", selected)))
                }),
        )
        .child(
            row("Background")
                .child(choice("plot-bg-dark", "Dark", state.background == Background::Dark, |a| {
                    a.plot_export.background = Background::Dark
                }, cx))
                .child(choice("plot-bg-white", "White", state.background == Background::White, |a| {
                    a.plot_export.background = Background::White
                }, cx)),
        )
        .child(
            row("Title").child(choice("plot-title", if state.title { "☑" } else { "☐" }, state.title, |a| {
                a.plot_export.title = !a.plot_export.title
            }, cx))
            .child(div().text_xs().text_color(colors::TEXT_MUTED).child("File name as title")),
        )
        .when_some(state.error.clone(), |el, error| {
            el.child(div().text_xs().text_color(rgb(0xf87171)).child(error))
        })
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(button("plot-export-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                    this.plot_export.open = false;
                    cx.notify();
                })))
                .child(
                    button("plot-export-go", if state.to_file { "Save..." } else { "Copy" }, true)
                        .on_click(cx.listener(|this, _, window, cx| export_from_dialog(this, window, cx))),
                ),
        );

    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000066))
            .when_some(state.focus.as_ref(), |el, focus| el.track_focus(focus))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.plot_export.open = false;
                        cx.notify();
                    }
                    "enter" => export_from_dialog(this, window, cx),
                    _ => {}
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.plot_export.open = false;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element(),
    )
}
