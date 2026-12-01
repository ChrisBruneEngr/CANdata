//! The Export CSV dialog (File → Export CSV...): choose the time range, the
//! signals, the time step and whether times start at 0, then where to save.
//! The writing itself is in `crate::csv_export`.

use crate::app::CanDataApp;
use crate::csv_export::{self, Databases, SignalChoice, TimeGrid};
use crate::ui::theme::{colors, spacing};
use gpui::prelude::*;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::Sizable;

/// Time step the dialog starts with, in seconds.
const DEFAULT_STEP_S: &str = "0.01";

/// The dialog's choices, kept between exports.
#[derive(Default)]
pub struct CsvExportState {
    pub open: bool,
    /// Export only the time span the plot shows, instead of the whole log.
    pub displayed_range: bool,
    pub signals: SignalChoice,
    /// Write times from 0 instead of absolute times.
    pub zero_time: bool,
    pub step_input: Option<Entity<InputState>>,
    /// Why the last Export press could not go ahead.
    pub error: Option<String>,
    /// An export is being written; another can't start until it is done.
    pub busy: bool,
}

/// Open the dialog, with the time step box focused.
pub fn open(app: &mut CanDataApp, window: &mut Window, cx: &mut Context<CanDataApp>) {
    if app.messages.is_empty() {
        app.status_msg = "Open a BLF file before exporting CSV".into();
        cx.notify();
        return;
    }
    if app.csv_export.busy {
        app.status_msg = "A CSV export is still being written".into();
        cx.notify();
        return;
    }
    let input = app
        .csv_export
        .step_input
        .get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_STEP_S));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => start_export(this, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            input
        })
        .clone();
    input.update(cx, |state, cx| state.focus(window, cx));
    app.csv_export.open = true;
    app.csv_export.error = None;
    cx.notify();
}

fn close(app: &mut CanDataApp) {
    app.csv_export.open = false;
    app.csv_export.error = None;
}

/// The time step typed in the dialog, in seconds.
fn typed_step(app: &CanDataApp, cx: &App) -> Result<f64, String> {
    let text = app
        .csv_export
        .step_input
        .as_ref()
        .map(|i| i.read(cx).value().trim().to_string())
        .unwrap_or_default();
    match text.parse::<f64>() {
        Ok(step) if step.is_finite() && step > 0.0 => Ok(step),
        Ok(_) => Err("The time step must be more than 0 s".into()),
        Err(_) => Err("The time step must be a number of seconds".into()),
    }
}

/// The time span to export, in seconds.
fn export_range(app: &CanDataApp) -> Result<(f64, f64), String> {
    if app.csv_export.displayed_range {
        crate::ui::views::chart_view::visible_time_range(app)
            .ok_or_else(|| "The plot shows no time range yet; plot a signal or choose Entire log".into())
    } else {
        csv_export::log_time_range(&app.messages).ok_or_else(|| "The log has no CAN or LIN frames".into())
    }
}

/// The time steps the dialog's choices give.
fn grid(app: &CanDataApp, cx: &App) -> Result<TimeGrid, String> {
    let step = typed_step(app, cx)?;
    let (start, end) = export_range(app)?;
    TimeGrid::new(start, end, step, app.csv_export.zero_time)
}

/// Check the choices, gather the columns, ask where to save and write the
/// file in the background.
fn start_export(app: &mut CanDataApp, cx: &mut Context<CanDataApp>) {
    if !app.csv_export.open || app.csv_export.busy {
        return;
    }
    let grid = match grid(app, cx) {
        Ok(grid) => grid,
        Err(e) => {
            app.csv_export.error = Some(e);
            cx.notify();
            return;
        }
    };
    let (columns, skipped) = csv_export::build_columns(app, app.csv_export.signals);
    if columns.is_empty() {
        app.csv_export.error = Some(match app.csv_export.signals {
            SignalChoice::Displayed => "No signals are plotted in this window".into(),
            SignalChoice::All => "No signals in the active library have data in this log".into(),
        });
        cx.notify();
        return;
    }
    close(app);
    app.csv_export.busy = true;

    let messages = app.messages.clone();
    let databases = Databases { dbc: app.dbc_channels.clone(), ldf: app.ldf_channels.clone() };
    let default_name = app
        .current_file_name
        .as_deref()
        .and_then(|name| std::path::Path::new(name).file_stem())
        .map(|stem| format!("{}.csv", stem.to_string_lossy()))
        .unwrap_or_else(|| "export.csv".into());

    cx.spawn(async move |this, cx| {
        let file = rfd::AsyncFileDialog::new()
            .set_title("Export CSV")
            .add_filter("CSV Files", &["csv"])
            .set_file_name(&default_name)
            .save_file()
            .await;
        let Some(file) = file else {
            if let Some(entity) = this.upgrade() {
                entity.update(cx, |app, cx| {
                    app.csv_export.busy = false;
                    app.status_msg = "CSV export cancelled".into();
                    cx.notify();
                });
            }
            return;
        };
        let dest = file.path().to_owned();
        if let Some(entity) = this.upgrade() {
            entity.update(cx, |app, cx| {
                app.status_msg = format!("⏳ Writing {} rows to {}...", grid.rows, dest.display()).into();
                cx.notify();
            });
        }
        let column_count = columns.len();
        let dest_for_write = dest.clone();
        let result = cx
            .background_executor()
            .spawn(async move {
                let file = std::fs::File::create(&dest_for_write)?;
                csv_export::write_csv(file, &columns, &grid, &messages, &databases)
            })
            .await;
        let mut msg = match result {
            Ok(rows) => format!("Exported {} rows × {} signals to {}", rows, column_count, dest.display()),
            Err(e) => format!("❌ CSV export failed: {}", e),
        };
        if !skipped.is_empty() {
            msg.push_str(&format!(" — left out {} Math signal(s): {}", skipped.len(), skipped.join("; ")));
        }
        if let Some(entity) = this.upgrade() {
            entity.update(cx, |app, cx| {
                app.csv_export.busy = false;
                app.status_msg = msg.into();
                cx.notify();
            });
        }
    })
    .detach();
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
            this.csv_export.error = None;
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

/// The dialog over the whole window, while it is open.
pub fn render_csv_export_dialog(app: &CanDataApp, cx: &mut Context<CanDataApp>) -> Option<AnyElement> {
    let state = &app.csv_export;
    if !state.open {
        return None;
    }
    let input = state.step_input.clone()?;

    // What will be written, or why it can't be.
    let (note, is_error) = match &state.error {
        Some(e) => (e.clone(), true),
        None => match grid(app, cx) {
            Ok(grid) => (
                format!("{} rows over {:.3} s", grid.rows, (grid.rows - 1) as f64 * grid.step),
                false,
            ),
            Err(e) => (e, true),
        },
    };

    let card = div()
        .id("csv-export-card")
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
                .child("Export CSV"),
        )
        .child(
            row("Time range")
                .child(choice("csv-range-all", "Entire log", !state.displayed_range, |a| a.csv_export.displayed_range = false, cx))
                .child(choice("csv-range-shown", "Displayed window", state.displayed_range, |a| a.csv_export.displayed_range = true, cx)),
        )
        .child(
            row("Signals")
                .child(choice(
                    "csv-signals-all",
                    "All signals",
                    state.signals == SignalChoice::All,
                    |a| a.csv_export.signals = SignalChoice::All,
                    cx,
                ))
                .child(choice(
                    "csv-signals-shown",
                    "Displayed signals",
                    state.signals == SignalChoice::Displayed,
                    |a| a.csv_export.signals = SignalChoice::Displayed,
                    cx,
                )),
        )
        .child(
            row("Time step")
                .child(div().w(px(100.)).child(Input::new(&input).small()))
                .child(div().text_xs().text_color(colors::TEXT_MUTED).child("s")),
        )
        .child(
            row("Time")
                .child(choice("csv-time-absolute", "Absolute", !state.zero_time, |a| a.csv_export.zero_time = false, cx))
                .child(choice("csv-time-zero", "Start at 0", state.zero_time, |a| a.csv_export.zero_time = true, cx)),
        )
        .child(
            div()
                .text_xs()
                .text_color(if is_error { rgb(0xf87171) } else { colors::TEXT_MUTED })
                .child(note),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(button("csv-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                    close(this);
                    cx.notify();
                })))
                .child(button("csv-export", "Export...", true).on_click(cx.listener(|this, _, _, cx| {
                    start_export(this, cx);
                }))),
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
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    close(this);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    close(this);
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element(),
    )
}
