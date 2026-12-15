//! File ▸ Export KMZ…: where the drawing sits on the map (UTM grid or reference points, and the
//! datum), then a file to write. The window only builds parameters for the engine's EXPORTKMZ and
//! LATLON commands, which scripts and MCP call directly.

use serde_json::{Value, json};

use crate::{CadApp, Pick};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Auto,
    Utm,
    Points,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DatumChoice {
    /// The datum the drawing's coordinate system states (WGS 84 when it states none).
    Stated,
    Wgs84,
    Indian1975,
}

/// The window's choices; kept between openings so reference points are typed once.
struct KmzState {
    mode: Mode,
    zone: u8,
    south: bool,
    datum: DatumChoice,
    /// Drawing X, Y and latitude, longitude of each reference point.
    refs: Vec<[f64; 4]>,
    labels: bool,
    /// The last placement check or failure.
    report: Option<Result<String, String>>,
}

impl Default for KmzState {
    fn default() -> Self {
        KmzState { mode: Mode::Auto, zone: 47, south: false, datum: DatumChoice::Stated, refs: vec![[0.0; 4], [0.0; 4]], labels: true, report: None }
    }
}

thread_local! {
    static STATE: std::cell::RefCell<KmzState> = std::cell::RefCell::new(KmzState::default());
}

/// Open the window (menu, tool bar or typed EXPORTKMZ without parameters).
pub fn open(app: &mut CadApp) -> Result<Value, String> {
    STATE.with(|s| s.borrow_mut().report = None);
    app.ui.dialog = Some("exportkmz".into());
    Ok(Value::Null)
}

/// The placement parameters shared by EXPORTKMZ and LATLON.
fn params(s: &KmzState) -> Value {
    let mut p = json!({ "mode": match s.mode { Mode::Auto => "auto", Mode::Utm => "utm", Mode::Points => "points" } });
    match s.datum {
        DatumChoice::Stated => {}
        DatumChoice::Wgs84 => p["datum"] = json!("wgs84"),
        DatumChoice::Indian1975 => p["datum"] = json!("indian1975"),
    }
    // Automatic placement finds the drawing's own grid; a zone sent would override it.
    if s.mode == Mode::Utm {
        p["zone"] = json!(s.zone);
        p["south"] = json!(s.south);
    }
    if s.mode != Mode::Utm {
        // Rows still at latitude/longitude 0, 0 have not been filled in.
        let refs: Vec<Value> =
            s.refs.iter().filter(|r| r[2] != 0.0 || r[3] != 0.0).map(|r| json!({ "at": [r[0], r[1]], "lat": r[2], "lon": r[3] })).collect();
        if s.mode == Mode::Points || refs.len() >= 2 {
            p["refs"] = json!(refs);
        }
    }
    p
}

fn describe(r: &Value) -> String {
    let lat = r["points"][0]["lat"].as_f64().or_else(|| r["center"]["lat"].as_f64()).unwrap_or(f64::NAN);
    let lon = r["points"][0]["lon"].as_f64().or_else(|| r["center"]["lon"].as_f64()).unwrap_or(f64::NAN);
    let mut text = crate::tf!("Drawing centre: {lat}, {lon} (WGS 84)", lat = format!("{lat:.7}"), lon = format!("{lon:.7}"));
    if let Some(grid) = r["grid"].as_str() {
        let from = r["gridFrom"].as_str().unwrap_or_default();
        text.push('\n');
        text.push_str(&crate::tf!("Grid {grid}, stated by {from}", grid = grid, from = from));
    } else if let Some(zone) = r["zone"].as_u64() {
        let hemi = if r["south"].as_bool() == Some(true) { "S" } else { "N" };
        text.push('\n');
        text.push_str(&crate::tf!("UTM zone {zone}{hemi}", zone = zone, hemi = hemi));
    }
    if let Some(rms) = r["rms"].as_f64() {
        text.push('\n');
        text.push_str(&crate::tf!("Reference fit {rms} m", rms = format!("{rms:.3}")));
    }
    if let Some(w) = r["warnings"].as_array() {
        for w in w.iter().filter_map(Value::as_str) {
            text.push('\n');
            text.push_str(w);
        }
    }
    text
}

pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let mut state = STATE.with(|s| std::mem::take(&mut *s.borrow_mut()));
    let (mut check, mut export, mut cancel) = (false, false, false);
    let t = crate::theme::Tokens::get();
    let placement = params(&state);
    // Captions under a choice: small and dimmed, wrapped to the window's width.
    let note = |ui: &mut egui::Ui, text: &str| {
        ui.add(egui::Label::new(egui::RichText::new(text).small().color(t.text_dim)).wrap());
    };
    egui::Window::new(crate::tl!("Export KMZ"))
        .id(egui::Id::unique("cc_export_kmz"))
        .open(open)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .min_width(500.0)
        .show(ctx, |ui| {
            ui.set_max_width(520.0);

            // ── Where the drawing lies ──────────────────────────────────────
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong(crate::tl!("Where the drawing lies on the map"));
                ui.add_space(6.0);
                egui::Grid::new("cc_kmz_place").num_columns(2).spacing(egui::vec2(12.0, 6.0)).show(ui, |ui| {
                    ui.label(crate::tl!("Placement"));
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut state.mode, Mode::Auto, crate::tl!("Automatic"));
                        ui.radio_value(&mut state.mode, Mode::Utm, crate::tl!("UTM coordinates"));
                        ui.radio_value(&mut state.mode, Mode::Points, crate::tl!("Reference points"));
                    });
                    ui.end_row();
                    ui.label(crate::tl!("Datum"));
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut state.datum, DatumChoice::Stated, crate::tl!("As the drawing states"));
                        ui.radio_value(&mut state.datum, DatumChoice::Wgs84, "WGS 84");
                        ui.radio_value(&mut state.datum, DatumChoice::Indian1975, "Indian 1975");
                    });
                    ui.end_row();
                    if state.mode == Mode::Utm {
                        let label = ui.label(crate::tl!("UTM zone"));
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut state.zone).range(1..=60)).labelled_by(label.id);
                            ui.add_space(8.0);
                            ui.checkbox(&mut state.south, crate::tl!("Southern hemisphere"));
                        });
                        ui.end_row();
                    }
                });
                ui.add_space(4.0);
                match state.mode {
                    Mode::Auto => note(
                        ui,
                        crate::tl!(
                            "Uses the coordinate system the drawing states (its geographic location), else one stated by another open drawing or a drawing in the same folder, else UTM; only layers that are on are exported."
                        ),
                    ),
                    Mode::Utm => note(ui, crate::tl!("Thailand: zone 47 west of 102°E, zone 48 east of it.")),
                    Mode::Points => {}
                }
            });

            // ── Reference points ────────────────────────────────────────────
            if state.mode != Mode::Utm {
                ui.add_space(6.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.strong(crate::tl!("Reference points"));
                        if state.mode == Mode::Auto {
                            ui.label(egui::RichText::new(crate::tl!("(optional)")).small().color(t.text_dim));
                        }
                    });
                    note(ui, crate::tl!("A drawing point and its latitude and longitude; two or more points place the drawing."));
                    ui.add_space(4.0);
                    let mut remove = None;
                    let n = state.refs.len();
                    egui::Grid::new("cc_kmz_refs").num_columns(6).striped(true).spacing(egui::vec2(6.0, 4.0)).show(ui, |ui| {
                        let heads = ["", crate::tl!("Drawing X"), crate::tl!("Drawing Y"), crate::tl!("Latitude"), crate::tl!("Longitude"), ""];
                        for head in heads {
                            ui.label(egui::RichText::new(head).small().color(t.text_dim));
                        }
                        ui.end_row();
                        for (i, r) in state.refs.iter_mut().enumerate() {
                            ui.label(egui::RichText::new(format!("{}", i + 1)).color(t.text_dim));
                            for (k, v) in r.iter_mut().enumerate() {
                                let (speed, range, decimals) = match k {
                                    2 => (1e-5, -84.0..=84.0, 7),
                                    3 => (1e-5, -180.0..=180.0, 7),
                                    _ => (1.0, -1e12..=1e12, 4),
                                };
                                ui.add_sized(
                                    [96.0, ui.spacing().interact_size.y],
                                    egui::DragValue::new(v).speed(speed).range(range).fixed_decimals(decimals).clamp_existing_to_range(false),
                                );
                            }
                            if ui.add_enabled(n > 2, egui::Button::new(crate::tl!("Remove")).small()).clicked() {
                                remove = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                    if let Some(i) = remove {
                        state.refs.remove(i);
                    }
                    ui.add_space(2.0);
                    if ui.small_button(crate::tl!("Add Point")).clicked() {
                        state.refs.push([0.0; 4]);
                    }
                });
            }

            // ── Options ─────────────────────────────────────────────────────
            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.checkbox(&mut state.labels, crate::tl!("Show text as map labels"));
            });

            // ── Result of the last check ────────────────────────────────────
            if let Some(report) = &state.report {
                ui.add_space(6.0);
                let (text, colour) = match report {
                    Ok(text) => (text.as_str(), t.text),
                    Err(e) => (e.as_str(), t.warn),
                };
                egui::Frame::new()
                    .fill(t.field)
                    .stroke(egui::Stroke::new(1.0, if report.is_ok() { t.border } else { t.warn }))
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let shown = ui
                            .vertical(|ui| {
                                for line in text.lines() {
                                    ui.add(egui::Label::new(egui::RichText::new(line).color(colour)).wrap());
                                }
                            })
                            .response;
                        ui.ctx().accesskit_node_builder(shown.id, |node| node.set_live(egui::accesskit::Live::Polite));
                    });
            }

            ui.add_space(6.0);
            ui.separator();
            ui.horizontal(|ui| {
                check = ui.button(crate::tl!("Check Location")).clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    cancel = ui.button(crate::tl!("Cancel")).clicked();
                    export = ui.button(crate::tl!("Export...")).clicked();
                });
            });
        });
    // A check shown for other choices would read as this placement's.
    if params(&state) != placement {
        state.report = None;
    }
    if crate::framework::escape_pressed(ctx) {
        cancel = true;
    }
    if check {
        state.report = Some(app.run("latlon", params(&state)).map(|r| describe(&r)));
    }
    if export {
        let mut p = params(&state);
        p["labels"] = json!(state.labels);
        let title = app.session.state().map(|s| s.title.clone()).unwrap_or_default();
        let stem = std::path::Path::new(&title)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Drawing".into());
        // Check before asking for a file, so a drawing that can't be placed says why here.
        match app.run("latlon", params(&state)) {
            Err(e) => state.report = Some(Err(e)),
            Ok(_) => {
                let picked = app.pick_then(Pick::Save(format!("{stem}.kmz")), move |app, path| {
                    let mut p = p;
                    p["path"] = json!(path);
                    let r = app.run("exportkmz", p)?;
                    app.set_status(format!("{} · {}", r["message"].as_str().unwrap_or_default(), describe(&r).replace('\n', " · ")));
                    Ok(r)
                });
                match picked {
                    Some(Err(e)) => state.report = Some(Err(e)),
                    Some(Ok(_)) => *open = false,
                    None => {
                        state.report =
                            Some(Err(crate::tl!("This build has no file dialog: run exportkmz with parameters from the command line.").to_string()))
                    }
                }
            }
        }
    }
    if cancel {
        *open = false;
    }
    STATE.with(|s| *s.borrow_mut() = state);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Automatic placement sends reference points only once two rows are filled in, so an
    /// untouched table never turns a UTM drawing into a points fit.
    #[test]
    fn automatic_mode_sends_only_filled_reference_points() {
        let mut s = KmzState::default();
        assert!(params(&s).get("refs").is_none());
        assert!(params(&s).get("zone").is_none() && params(&s).get("datum").is_none(), "automatic placement uses the drawing's own grid");
        s.refs[0] = [0.0, 0.0, 14.88, 102.02];
        assert!(params(&s).get("refs").is_none(), "one filled row can't place the drawing");
        s.refs[1] = [100.0, 0.0, 14.88, 102.03];
        assert_eq!(params(&s)["refs"].as_array().map(Vec::len), Some(2));
        s.mode = Mode::Utm;
        assert!(params(&s).get("refs").is_none());
    }
}
