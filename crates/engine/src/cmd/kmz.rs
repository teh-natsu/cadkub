//! EXPORTKMZ: the model space as a KMZ map file (Google Earth and other map viewers), placed on
//! the map from UTM grid coordinates or from reference points; LATLON: where drawing points lie
//! on the map. Both work out the drawing's map placement the same way ([`Placement`]).

mod geo;
mod geodata;
mod zip;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cadcraft_color::Rgb;
use cadcraft_doc::{Drawing, EntityKind, Space};
use cadcraft_geom::{Bounds2, Vec2};
use cadcraft_render::{Kind, NO_LAYER};
use serde_json::{Value, json};

use self::geo::{Datum, Grid, Similarity, Zone};
use self::geodata::DrawingGrid;
use super::file::base64_encode;
use super::{CommandSpec, bad, point_value, str_param};
use crate::{Result, Session};

/// UTM zone assumed when none is given: it covers western and central Thailand (zone 48 is
/// taken instead when only it puts the drawing in Thailand).
const DEFAULT_ZONE: u8 = 47;
/// Thailand's latitude and longitude range, degrees, for choosing a zone.
const THAILAND_LAT: (f64, f64) = (5.5, 20.6);
const THAILAND_LON: (f64, f64) = (97.3, 105.7);
/// Filled triangles one export writes at most (fills and outline-font text).
const MAX_TRIANGLES: usize = 200_000;
/// Chord tolerance of curves on the map, metres.
const CHORD_METRES: f64 = 0.02;

macro_rules! geo_params {
    () => {
        "mode?: auto|grid|utm|points (default auto: points when `refs` are given, else the coordinate system the drawing states (its geographic location), else one stated by another open drawing or a drawing in the same folder, else UTM), grid?: {lon0, lat0?: 0, k?: 1, fe?: 0, fn?: 0} (a Transverse Mercator grid: central meridian, latitude of origin, scale factor, false easting and northing), gridFrom?: drawing file whose stated coordinate system to use, zone?: 1..60 (UTM zone; default 47, or the first reference point's), south?: false, datum?: wgs84|indian1975 (the datum of the drawing's grid and of `refs`; default wgs84), unit?: metres per drawing unit (UTM mode; default: 1 if the extents are UTM metres, else from INSUNITS), refs?: [{at: [x,y], lat, lon}] (2 or more drawing points with their latitude/longitude)"
    };
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("exportkmz", "Export KMZ...", run_exportkmz)
            .menu(&["File", "Export KMZ..."])
            .alias(&["kmz"])
            .params(concat!(
                "{path? (else returns base64 `data`), name?: document name, labels?: true (text as map labels), ",
                geo_params!(),
                "} → {format: \"kmz\", bytes, path? | data, mode, grid? (name), gridFrom?, zone?, south?, datum, unit? (UTM), scale?, rotation?, rms? (points; metres), center: {lat, lon}, bounds: {north, south, east, west}, layers, placemarks, warnings?}: model space as KML lines, fills and points per layer, in WGS 84"
            ))
            .noundo(),
        CommandSpec::new("latlon", "Latitude/Longitude", run_latlon)
            .params(concat!("{points?: [[x,y], …] | at?: [x,y] (default: the middle of the drawing), ", geo_params!(), "} → {points: [{x, y, lat, lon}] (WGS 84), mode, grid?, gridFrom?, zone?, south?, datum, warnings?}"))
            .noundo(),
    ]
}

/// How drawing coordinates become map coordinates.
struct Placement {
    /// The map grid that `grid` puts drawing points on.
    map: Grid,
    /// The UTM zone, when `map` is one.
    zone: Option<Zone>,
    /// A stated grid's name, and where it was found.
    grid_name: Option<String>,
    grid_from: Option<String>,
    datum: Datum,
    datum_name: &'static str,
    /// Drawing point → UTM metres on `datum`.
    grid: Similarity,
    mode: &'static str,
    /// Points mode: the fit's root-mean-square miss at the reference points, metres.
    rms: Option<f64>,
    /// UTM mode: the site; objects far outside it are strays with no place on the map.
    site: Option<Site>,
    warnings: Vec<String>,
}

impl Placement {
    /// WGS 84 latitude/longitude (degrees) of a drawing point.
    fn latlon(&self, p: Vec2) -> (f64, f64) {
        let (lat, lon) = geo::from_utm(self.datum.ellipsoid, self.map, self.grid.apply(p));
        self.datum.to_wgs84(lat, lon)
    }

    fn report(&self, r: &mut Value) {
        let Some(o) = r.as_object_mut() else { return };
        o.insert("mode".into(), json!(self.mode));
        if let Some(z) = self.zone {
            o.insert("zone".into(), json!(z.number));
            o.insert("south".into(), json!(z.south));
        }
        if let Some(name) = &self.grid_name {
            o.insert("grid".into(), json!(name));
        }
        if let Some(from) = &self.grid_from {
            o.insert("gridFrom".into(), json!(from));
        }
        o.insert("datum".into(), json!(self.datum_name));
        if self.mode != "points" {
            o.insert("unit".into(), json!(self.grid.a));
        } else {
            o.insert("scale".into(), json!(self.grid.scale()));
            o.insert("rotation".into(), json!(self.grid.rotation()));
        }
        if let Some(rms) = self.rms {
            o.insert("rms".into(), json!(rms));
        }
        if !self.warnings.is_empty() {
            o.insert("warnings".into(), json!(self.warnings));
        }
    }
}

/// Most a surveyed area spans, in drawing units times this, around the middle of its objects.
const SITE_SPAN: f64 = 0.25;
/// The least reach of a site; a larger one means the drawing is on a survey grid (points
/// mode leaves strays in a local drawing near 0,0 alone).
const SURVEY_REACH: f64 = 5_000.0;

/// The extents of model space without stray objects far from the rest (a drawing often has a
/// title block or a stray object at 0,0 or far off): the objects whose bounds lie within a
/// quarter of the middle objects' coordinate magnitude of their median centre. Returns the
/// bounds and how many objects were left out.
pub(super) fn map_extents(d: &Drawing) -> (Bounds2, usize, Site) {
    let mut cache = cadcraft_doc::BlockBoundsCache::default();
    let boxes: Vec<Bounds2> = d
        .model
        .iter()
        .filter(|e| d.in_extents(e))
        .map(|e| cadcraft_doc::extent_bounds_cached(d, e, &mut cache))
        .filter(|b| !b.is_empty() && b.min.x.is_finite() && b.min.y.is_finite() && b.max.x.is_finite() && b.max.y.is_finite())
        .collect();
    if boxes.is_empty() {
        return (Bounds2::EMPTY, 0, Site { mid: Vec2::ZERO, reach: f64::INFINITY });
    }
    let median = |f: &dyn Fn(&Bounds2) -> f64| {
        let mut v: Vec<f64> = boxes.iter().map(f).collect();
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let mid = Vec2::new(median(&|b| b.center().x), median(&|b| b.center().y));
    // A site is at most a few tens of kilometres across; scale the reach with the coordinates so
    // drawings in millimetres keep their whole site too.
    let reach = (mid.x.abs().max(mid.y.abs()) * SITE_SPAN).max(SURVEY_REACH);
    let mut out = Bounds2::EMPTY;
    let mut left = 0;
    for b in &boxes {
        if b.min.dist(mid) <= reach && b.max.dist(mid) <= reach {
            out = out.union(b);
        } else {
            left += 1;
        }
    }
    (out, left, Site { mid, reach })
}

/// Where the surveyed objects are, in drawing units: within `reach` of `mid`.
#[derive(Clone, Copy)]
pub(super) struct Site {
    mid: Vec2,
    reach: f64,
}

fn is_utm(b: Bounds2, unit: f64) -> bool {
    let (lo, hi) = (b.min * unit, b.max * unit);
    !b.is_empty() && lo.x >= 100_000.0 && hi.x <= 900_000.0 && lo.y >= 0.0 && hi.y <= 10_000_000.0
}

/// Metres per drawing unit by `$INSUNITS` (unitless counts as millimetres).
fn insunits_metres(d: &Drawing) -> f64 {
    0.001 / super::exchange::units_per_mm(d)
}

fn number(cmd: &str, p: &Value, key: &str) -> Result<Option<f64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| bad(cmd, format!("`{key}` must be a number"))),
    }
}

fn placement(cmd: &str, s: &Session, p: &Value) -> Result<Placement> {
    let d = s.doc()?;
    let datum_given = str_param(p, "datum").is_some();
    let (datum, datum_name) = match str_param(p, "datum").map(|s| s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "")) {
        None => (Datum::WGS84, "wgs84"),
        Some(s) if s == "wgs84" => (Datum::WGS84, "wgs84"),
        Some(s) if s == "indian1975" || s == "indian75" || s == "i75" => (Datum::INDIAN_1975, "indian1975"),
        Some(_) => return Err(bad(cmd, "`datum` must be wgs84 or indian1975")),
    };
    let zone_number = match number(cmd, p, "zone")? {
        None => None,
        Some(z) if (1.0..=60.0).contains(&z) && z.fract() == 0.0 => Some(z as u8),
        Some(_) => return Err(bad(cmd, "`zone` must be a whole number from 1 to 60")),
    };
    let south = p.get("south").and_then(Value::as_bool);
    let refs = match p.get("refs") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|r| {
                let at = r.get("at").and_then(point_value);
                let lat = r.get("lat").and_then(Value::as_f64).filter(|v| (-84.0..=84.0).contains(v));
                let lon = r.get("lon").and_then(Value::as_f64).filter(|v| (-180.0..=180.0).contains(v));
                match (at, lat, lon) {
                    (Some(at), Some(lat), Some(lon)) => Ok((at, lat, lon)),
                    _ => Err(bad(cmd, "each of `refs` must be {at: [x,y], lat: -84..84, lon: -180..180}")),
                }
            })
            .collect::<Result<Vec<_>>>()?,
        Some(_) => return Err(bad(cmd, "`refs` must be a list of {at: [x,y], lat, lon}")),
    };
    let mode = match str_param(p, "mode").map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto") => {
            if refs.is_empty() {
                "auto"
            } else {
                "points"
            }
        }
        Some("utm") => "utm",
        Some("grid") => "grid",
        Some("points") => "points",
        Some(_) => return Err(bad(cmd, "`mode` must be auto, grid, utm or points")),
    };
    let mut warnings = Vec::new();
    if mode == "points" {
        if refs.len() < 2 {
            return Err(bad(cmd, "points mode needs at least 2 `refs` (drawing points with their latitude/longitude)"));
        }
        let (lat0, lon0) = (refs[0].1, refs[0].2);
        let zone = Zone { number: zone_number.unwrap_or(Zone::of(lat0, lon0).number), south: south.unwrap_or(lat0 < 0.0) };
        let pairs: Vec<(Vec2, Vec2)> = refs.iter().map(|&(at, lat, lon)| (at, geo::to_utm(datum.ellipsoid, zone, lat, lon))).collect();
        let grid = Similarity::fit(&pairs).ok_or_else(|| bad(cmd, "the reference points must be at different places in the drawing"))?;
        let rms = (pairs.iter().map(|(a, b)| grid.apply(*a).dist(*b).powi(2)).sum::<f64>() / pairs.len() as f64).sqrt();
        if pairs.len() > 2 && rms > 1.0 {
            warnings.push(format!("the reference points disagree by {rms:.2} m (root mean square): check them"));
        }
        // Survey grids (large coordinates) have strays far off; a local drawing near 0,0 keeps all.
        let site = Some(map_extents(d).2).filter(|s| s.reach.is_finite() && s.reach > SURVEY_REACH);
        return Ok(Placement {
            map: zone.into(),
            zone: Some(zone),
            grid_name: None,
            grid_from: None,
            datum,
            datum_name,
            grid,
            mode,
            rms: Some(rms),
            site,
            warnings,
        });
    }
    let (extents, strays, site) = map_extents(d);
    if strays > 0 {
        warnings.push(format!("{strays} objects far from the rest of the drawing were not used to find its place"));
    }
    if mode == "grid" || mode == "auto" && zone_number.is_none() {
        if let Some((stated, from)) = stated_grid(cmd, s, p)? {
            let unit = number(cmd, p, "unit")?.filter(|u| *u > 0.0).unwrap_or(stated.unit);
            let fit = Similarity { a: unit, b: 0.0, t: Vec2::ZERO };
            let (datum, datum_name) = if datum_given { (datum, datum_name) } else { (stated.datum, stated.datum_name) };
            let (lat, lon) = geo::from_utm(datum.ellipsoid, stated.grid, fit.apply(extents.center()));
            // A grid another drawing states only fits drawings on it: the site must land near its
            // central meridian.
            let own = from == "this drawing" || from == "given";
            if extents.is_empty() || own || (lat.abs() < 85.0 && (lon - stated.grid.lon0).abs() < 10.0) {
                warnings.extend(stated.note);
                return Ok(Placement {
                    map: stated.grid,
                    zone: None,
                    grid_name: Some(stated.name),
                    grid_from: Some(from),
                    datum,
                    datum_name,
                    grid: fit,
                    mode: "grid",
                    rms: None,
                    site: Some(site),
                    warnings,
                });
            }
        }
        if mode == "grid" {
            return Err(bad(
                cmd,
                "no coordinate system found: the drawing states none (geographic location), nor do other open drawings or drawings in its folder; give `grid`, `zone` or `refs`",
            ));
        }
    }
    let mode = "utm";
    let unit = match number(cmd, p, "unit")? {
        Some(u) if u > 0.0 => u,
        Some(_) => return Err(bad(cmd, "`unit` must be greater than 0")),
        None => {
            let by_units = insunits_metres(d);
            if is_utm(extents, by_units) {
                by_units
            } else if is_utm(extents, 1.0) {
                1.0
            } else if extents.is_empty() {
                return Err(bad(cmd, "model space is empty"));
            } else {
                return Err(bad(
                    cmd,
                    "the drawing's coordinates are not UTM grid coordinates (eastings 100,000–900,000 m): give 2 or more `refs` (drawing points with their latitude/longitude), or `unit` if the drawing is in another unit",
                ));
            }
        }
    };
    if !extents.is_empty() && !is_utm(extents, unit) {
        warnings.push("the extents reach outside the UTM grid's range (eastings 100,000–900,000 m): check `unit` and `zone`".into());
    }
    let south = south.unwrap_or(false);
    let grid = Similarity { a: unit, b: 0.0, t: Vec2::ZERO };
    let zone = match zone_number {
        Some(n) => Zone { number: n, south },
        None => {
            // The grid can't say its zone. Thai projects use zone 47 or 48, either carried past
            // 102°E: take the one that puts the site in Thailand.
            let centre = grid.apply(extents.center());
            let in_thailand = |n: u8| {
                let (lat, lon) = geo::from_utm(datum.ellipsoid, Zone { number: n, south }, centre);
                !extents.is_empty() && (THAILAND_LAT.0..=THAILAND_LAT.1).contains(&lat) && (THAILAND_LON.0..=THAILAND_LON.1).contains(&lon)
            };
            let n = if !in_thailand(DEFAULT_ZONE) && in_thailand(DEFAULT_ZONE + 1) { DEFAULT_ZONE + 1 } else { DEFAULT_ZONE };
            let other = if n == DEFAULT_ZONE { DEFAULT_ZONE + 1 } else { DEFAULT_ZONE };
            warnings.push(format!(
                "UTM zone not given: took zone {n}N, which puts the drawing in Thailand; give `zone` ({other} or another) if it belongs elsewhere"
            ));
            Zone { number: n, south }
        }
    };
    Ok(Placement {
        map: zone.into(),
        zone: Some(zone),
        grid_name: None,
        grid_from: None,
        datum,
        datum_name,
        grid,
        mode,
        rms: None,
        site: Some(site),
        warnings,
    })
}

/// A grid stated for the drawing: by the `grid` or `gridFrom` parameter, by the drawing's own
/// geographic location, by another open drawing's, or by a drawing in the same folder (the X-refs
/// of one project usually are, and often only one of them carries the location). Returns it and
/// where it came from.
fn stated_grid(cmd: &str, s: &Session, p: &Value) -> Result<Option<(DrawingGrid, String)>> {
    if let Some(g) = p.get("grid").filter(|g| !g.is_null()) {
        let f = |k: &str, default: Option<f64>| g.get(k).and_then(Value::as_f64).or(default).filter(|v| v.is_finite());
        let (Some(lon0), Some(lat0), Some(k0), Some(fe), Some(fn_)) =
            (f("lon0", None), f("lat0", Some(0.0)), f("k", Some(1.0)), f("fe", Some(0.0)), f("fn", Some(0.0)))
        else {
            return Err(bad(cmd, "`grid` must be {lon0, lat0?, k?, fe?, fn?} (numbers)"));
        };
        if !(0.5..=1.5).contains(&k0) || lon0.abs() > 180.0 {
            return Err(bad(cmd, "`grid` needs lon0 within ±180 and k near 1"));
        }
        let grid = Grid { lon0, lat0, k0, fe, fn_ };
        let given = DrawingGrid { name: "Transverse Mercator".into(), grid, datum: Datum::WGS84, datum_name: "wgs84", unit: 1.0, note: None };
        return Ok(Some((given, "given".into())));
    }
    if let Some(path) = str_param(p, "gridFrom") {
        return match file_grid(path).map_err(|e| bad(cmd, e))? {
            Some(g) => Ok(Some((g, file_name(path)))),
            None => Err(bad(cmd, format!("{} states no coordinate system CadKub can use", file_name(path)))),
        };
    }
    if let Some(g) = geodata::of(s.doc()?) {
        return Ok(Some((g, "this drawing".into())));
    }
    for (i, other) in s.docs.iter().enumerate() {
        if i != s.active
            && let Some(g) = geodata::of(&other.doc)
        {
            return Ok(Some((g, other.title.clone())));
        }
    }
    Ok(s.state().ok().and_then(|st| st.path.clone()).and_then(|path| sibling_grid(&path)))
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}

/// Drawings in a folder searched for a stated grid, at most.
const MAX_SIBLINGS: usize = 16;
/// Largest sibling drawing read for its grid.
const MAX_SIBLING_BYTES: u64 = 128 << 20;

/// The grid a drawing file states, read once per file version.
fn file_grid(path: &str) -> std::result::Result<Option<DrawingGrid>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Err("files can't be read on the web".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::collections::HashMap;
        use std::sync::Mutex;
        type Key = (String, std::time::SystemTime, u64);
        static CACHE: Mutex<Option<HashMap<Key, Option<DrawingGrid>>>> = Mutex::new(None);
        crate::file_access::check_read(path)?;
        let meta = std::fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
        if meta.len() > MAX_SIBLING_BYTES {
            return Ok(None);
        }
        let key = (path.to_string(), meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len());
        if let Some(found) = CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(&key).cloned())) {
            return Ok(found);
        }
        let hooks = super::file::io().ok_or("file formats are not available in this build")?;
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let found = (hooks.read)(&bytes, path).ok().and_then(|d| geodata::of(&d));
        if let Ok(mut c) = CACHE.lock() {
            c.get_or_insert_with(HashMap::new).insert(key, found.clone());
        }
        Ok(found)
    }
}

/// The first grid stated by a drawing in `path`'s folder, those sharing the longest start of
/// the name first (one project's files share a prefix).
fn sibling_grid(path: &str) -> Option<(DrawingGrid, String)> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let me = std::path::Path::new(path);
        let my_name = me.file_name()?.to_string_lossy().to_lowercase();
        let mut files: Vec<(usize, std::path::PathBuf)> = std::fs::read_dir(me.parent()?)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("dwg") || x.eq_ignore_ascii_case("dxf")))
            .filter_map(|f| {
                let name = f.file_name()?.to_string_lossy().to_lowercase();
                (name != my_name).then(|| (name.chars().zip(my_name.chars()).take_while(|(a, b)| a == b).count(), f))
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        files.into_iter().take(MAX_SIBLINGS).find_map(|(_, f)| {
            let p = f.to_string_lossy().to_string();
            file_grid(&p).ok().flatten().map(|g| (g, file_name(&p)))
        })
    }
}

fn run_latlon(s: &mut Session, p: &Value) -> Result<Value> {
    let d = s.doc()?;
    let pts: Vec<Vec2> = match (p.get("points"), p.get("at")) {
        (Some(Value::Array(a)), _) => a.iter().map(point_value).collect::<Option<_>>().ok_or_else(|| bad("latlon", "`points` must be [[x,y], …]"))?,
        (None, Some(v)) => vec![point_value(v).ok_or_else(|| bad("latlon", "`at` must be a point [x, y]"))?],
        _ => match map_extents(d).0 {
            b if b.is_empty() => return Err(bad("latlon", "model space is empty: give `points` or `at`")),
            b => vec![b.center()],
        },
    };
    let place = placement("latlon", s, p)?;
    let out: Vec<Value> = pts
        .iter()
        .map(|q| {
            let (lat, lon) = place.latlon(*q);
            json!({ "x": q.x, "y": q.y, "lat": lat, "lon": lon })
        })
        .collect();
    let mut r = json!({ "points": out });
    place.report(&mut r);
    Ok(r)
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => o.push(c),
        }
    }
    o
}

/// KML colour (`aabbggrr`).
fn kml_color(c: Rgb, alpha: u8) -> String {
    format!("{alpha:02x}{:02x}{:02x}{:02x}", c.2, c.1, c.0)
}

/// The geometry of one layer drawn in one colour, as KML elements.
#[derive(Default)]
struct Group {
    geometry: String,
    count: usize,
}

struct Kml {
    place: Placement,
    bounds: Option<(f64, f64, f64, f64)>,
}

impl Kml {
    /// Whether a drawing point has a place on the map (stray objects far outside the grid don't).
    fn placeable(&self, p: Vec2) -> bool {
        if self.place.site.is_some_and(|s| p.dist(s.mid) > s.reach) {
            return false;
        }
        let (lat, lon) = self.place.latlon(p);
        lat.is_finite() && lon.is_finite() && lat.abs() <= 85.0 && lon.abs() <= 360.0
    }

    fn coord(&mut self, out: &mut String, p: Vec2) {
        let (lat, lon) = self.place.latlon(p);
        let b = self.bounds.get_or_insert((lat, lat, lon, lon));
        *b = (b.0.max(lat), b.1.min(lat), b.2.max(lon), b.3.min(lon));
        let _ = write!(out, "{lon:.8},{lat:.8} ");
    }
}

/// Map labels (point placemarks) for the TEXT and MTEXT of model space on layers that are on.
fn text_labels(d: &Drawing, kml: &mut Kml) -> (String, usize) {
    let mut marks = String::new();
    let mut count = 0usize;
    for e in d.model.iter() {
        let (at, value) = match &e.kind {
            EntityKind::Text(t) => (t.insert, t.value.clone()),
            EntityKind::MText(t) => (t.insert, cadcraft_fonts::plain_mtext(&t.contents)),
            _ => continue,
        };
        let at = Vec2::new(at.x, at.y);
        let visible = d.layers.iter().find(|l| l.name.eq_ignore_ascii_case(&e.common.layer)).is_none_or(|l| l.visible());
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if !visible || value.is_empty() || !kml.placeable(at) {
            continue;
        }
        let mut c = String::new();
        kml.coord(&mut c, at);
        let _ = write!(
            marks,
            "<Placemark><name>{}</name><styleUrl>#label</styleUrl><Point><coordinates>{}</coordinates></Point></Placemark>",
            xml_escape(&value),
            c.trim_end()
        );
        count += 1;
    }
    (marks, count)
}

fn run_exportkmz(s: &mut Session, p: &Value) -> Result<Value> {
    let d = s.doc()?;
    let place = placement("exportkmz", s, p)?;
    let path = str_param(p, "path");
    let name = str_param(p, "name").map(str::to_string).unwrap_or_else(|| {
        path.and_then(|f| std::path::Path::new(f).file_stem()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Drawing".into())
    });
    let labels = p.get("labels").and_then(Value::as_bool).unwrap_or(true);
    let tolerance = CHORD_METRES / place.grid.scale().max(1e-12);
    // The map shows the layers that are on and thawed, as the screen does: a layer set not to plot
    // is still drawn (a plot build would leave it out).
    let mut shown = d.clone();
    for layer in shown.layers.iter_mut() {
        layer.plot = true;
    }
    let d = &shown;
    let list = cadcraft_render::build_plot(d, &Space::Model, &cadcraft_render::Options { tolerance, ..cadcraft_render::Options::default() });
    let mut kml = Kml { place, bounds: None };
    // Black background: colour 7 shows white over map imagery.
    let background = Rgb(0, 0, 0);
    let mut groups: BTreeMap<(u32, (u8, u8, u8)), Group> = BTreeMap::new();
    let (mut triangles, mut dropped_tris, mut skipped_lines, mut skipped_images, mut off_map) = (0usize, 0usize, 0usize, 0usize, 0usize);
    // With labels on, text drawn in outline fonts (thousands of filled triangles each) is left to
    // the labels.
    let glyphs: std::collections::HashSet<u32> = if labels { list.texts.iter().map(|g| g.prim).collect() } else { Default::default() };
    for (i, prim) in list.prims.iter().enumerate() {
        if glyphs.contains(&(i as u32)) {
            continue;
        }
        let layer = list.prim_layers.get(i).copied().unwrap_or(NO_LAYER);
        let color = prim.display_rgb(background);
        let pts = list.points(prim);
        if !pts.iter().all(|q| kml.placeable(*q)) {
            off_map += 1;
            continue;
        }
        let mut out = String::new();
        match prim.kind {
            Kind::Polyline if pts.len() >= 2 => {
                out.push_str("<LineString><tessellate>1</tessellate><coordinates>");
                for q in pts {
                    kml.coord(&mut out, *q);
                }
                out.push_str("</coordinates></LineString>");
            }
            Kind::Tris => {
                for t in pts.as_chunks::<3>().0 {
                    if triangles >= MAX_TRIANGLES {
                        dropped_tris += 1;
                        continue;
                    }
                    triangles += 1;
                    out.push_str("<Polygon><tessellate>1</tessellate><outerBoundaryIs><LinearRing><coordinates>");
                    for q in [t[0], t[1], t[2], t[0]] {
                        kml.coord(&mut out, q);
                    }
                    out.push_str("</coordinates></LinearRing></outerBoundaryIs></Polygon>");
                }
            }
            Kind::Point => {
                if let Some(q) = pts.first() {
                    out.push_str("<Point><coordinates>");
                    kml.coord(&mut out, *q);
                    out.push_str("</coordinates></Point>");
                }
            }
            Kind::Infinite { .. } => skipped_lines += 1,
            Kind::Image { .. } => skipped_images += 1,
            Kind::Polyline | Kind::Mask => {}
        }
        if !out.is_empty() {
            let g = groups.entry((layer, (color.0, color.1, color.2))).or_default();
            g.geometry.push_str(&out);
            g.count += 1;
        }
    }
    let (text_marks, text_count) = if labels { text_labels(d, &mut kml) } else { (String::new(), 0) };
    let Some((north, south, east, west)) = kml.bounds else {
        return Err(bad("exportkmz", "model space has nothing to put on the map"));
    };
    let mut doc = String::new();
    let _ = write!(
        doc,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Document><name>{}</name>",
        xml_escape(&name)
    );
    let colors: std::collections::BTreeSet<(u8, u8, u8)> = groups.keys().map(|(_, c)| *c).collect();
    let colors: Vec<Rgb> = colors.into_iter().map(|(r, g, b)| Rgb(r, g, b)).collect();
    for c in &colors {
        let _ = write!(
            doc,
            "<Style id=\"c{hex}\"><LineStyle><color>{line}</color><width>2</width></LineStyle><PolyStyle><color>{fill}</color><outline>0</outline></PolyStyle><IconStyle><color>{line}</color><scale>0.5</scale></IconStyle><LabelStyle><scale>0</scale></LabelStyle></Style>",
            hex = &c.hex()[1..],
            line = kml_color(*c, 0xff),
            fill = kml_color(*c, 0xb3),
        );
    }
    doc.push_str("<Style id=\"label\"><IconStyle><scale>0</scale></IconStyle><LabelStyle><scale>0.8</scale></LabelStyle></Style>");
    let mut layer_count = 0usize;
    let mut placemarks = 0usize;
    let mut current: Option<u32> = None;
    for ((layer, (r, g_, b)), g) in &groups {
        let color = Rgb(*r, *g_, *b);
        if current != Some(*layer) {
            if current.is_some() {
                doc.push_str("</Folder>");
            }
            current = Some(*layer);
            layer_count += 1;
            let lname = d.layers.get(*layer as usize).map(|l| l.name.as_str()).unwrap_or("0");
            let _ = write!(doc, "<Folder><name>{}</name>", xml_escape(lname));
        }
        let lname = d.layers.get(*layer as usize).map(|l| l.name.as_str()).unwrap_or("0");
        let _ = write!(
            doc,
            "<Placemark><name>{}</name><styleUrl>#c{}</styleUrl><MultiGeometry>{}</MultiGeometry></Placemark>",
            xml_escape(lname),
            &color.hex()[1..],
            g.geometry
        );
        placemarks += 1;
    }
    if current.is_some() {
        doc.push_str("</Folder>");
    }
    if text_count > 0 {
        let _ = write!(doc, "<Folder><name>Text labels</name>{text_marks}</Folder>");
        placemarks += text_count;
    }
    doc.push_str("</Document></kml>\n");
    let bytes = zip::write(&[("doc.kml", doc.as_bytes())]);

    let mut warnings = std::mem::take(&mut kml.place.warnings);
    if dropped_tris > 0 {
        warnings.push(format!("{dropped_tris} filled triangles past {MAX_TRIANGLES} were left out"));
    }
    if skipped_lines > 0 {
        warnings.push(format!("{skipped_lines} construction lines and rays were left out (they have no end on a map)"));
    }
    if off_map > 0 {
        warnings.push(format!("{off_map} drawn pieces lie far from the rest of the drawing and were left out"));
    }
    if skipped_images > 0 {
        warnings.push(format!("{skipped_images} raster images were left out"));
    }
    if list.truncated {
        warnings.push("the drawing is larger than one export draws: some objects were left out".into());
    }
    kml.place.warnings = warnings;
    let center = kml.place.latlon(map_extents(d).0.center());
    let mut r = match path {
        Some(path) => {
            super::exchange::write_file("exportkmz", path, &bytes)?;
            json!({ "path": path, "format": "kmz", "bytes": bytes.len(), "message": format!("Exported to {path}") })
        }
        None => json!({ "data": base64_encode(&bytes), "format": "kmz", "bytes": bytes.len() }),
    };
    if let Some(o) = r.as_object_mut() {
        o.insert("center".into(), json!({ "lat": center.0, "lon": center.1 }));
        o.insert("bounds".into(), json!({ "north": north, "south": south, "east": east, "west": west }));
        o.insert("layers".into(), json!(layer_count));
        o.insert("placemarks".into(), json!(placemarks));
    }
    kml.place.report(&mut r);
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::geo::Ellipsoid;
    use super::*;

    fn session_with_line(a: Vec2, b: Vec2) -> Session {
        let mut s = Session::new();
        s.cmdline(&format!("line {},{} {},{}", a.x, a.y, b.x, b.y)).expect("line");
        s.cmdline("").expect("end line");
        s
    }

    fn unpack(r: &Value) -> String {
        let data = super::super::file::base64_decode(r["data"].as_str().expect("data")).expect("base64");
        assert_eq!(&data[..4], b"PK\x03\x04");
        let packed = u32::from_le_bytes(data[18..22].try_into().expect("size")) as usize;
        let name_len = u16::from_le_bytes(data[26..28].try_into().expect("name")) as usize;
        assert_eq!(&data[30..30 + name_len], b"doc.kml");
        let start = 30 + name_len;
        let kml = miniz_oxide::inflate::decompress_to_vec(&data[start..start + packed]).expect("inflate");
        String::from_utf8(kml).expect("utf-8")
    }

    fn add_line(s: &mut Session, layer: &str, a: (f64, f64), b: (f64, f64)) {
        use cadcraft_doc::{Entity, Layer, Line};
        use cadcraft_geom::Vec3;
        let d = s.doc_mut().expect("drawing");
        if d.layer_mut(layer).is_none() {
            d.layers.push(Layer::new(layer));
        }
        let mut e = Entity::new(d.new_handle(), EntityKind::Line(Line { a: Vec3::new(a.0, a.1, 0.0), b: Vec3::new(b.0, b.1, 0.0) }));
        e.common.layer = layer.into();
        d.model.push(e);
    }

    /// The map shows the layers that are on: a layer turned off is left out, one set not to
    /// plot is kept.
    #[test]
    fn only_layers_that_are_on_are_exported() {
        let mut s = Session::new();
        add_line(&mut s, "SHOWN", (660_000.0, 1_520_000.0), (661_000.0, 1_520_500.0));
        add_line(&mut s, "NOPLOT", (660_000.0, 1_520_100.0), (661_000.0, 1_520_600.0));
        add_line(&mut s, "OFF", (660_000.0, 1_520_200.0), (661_000.0, 1_520_700.0));
        let d = s.doc_mut().expect("drawing");
        d.layer_mut("NOPLOT").expect("layer").plot = false;
        d.layer_mut("OFF").expect("layer").on = false;
        let kml = unpack(&run_exportkmz(&mut s, &json!({ "zone": 47 })).expect("export"));
        assert!(kml.contains("<name>SHOWN</name>") && kml.contains("<name>NOPLOT</name>"));
        assert!(!kml.contains("<name>OFF</name>"), "a layer that is off stays off the map");
    }

    /// A drawing that states its coordinate system (geographic location) is placed on that grid
    /// with no options: a point on the false easting lies on the grid's central meridian.
    #[test]
    fn a_stated_grid_places_the_drawing() {
        use cadcraft_doc::RawTag;
        let mut s = session_with_line(Vec2::new(100_000.0, 1_620_000.0), Vec2::new(101_000.0, 1_621_000.0));
        let xml = "<Dictionary><ProjectedCoordinateSystem><Name>P1</Name><DatumId>WGS84</DatumId><OperationMethodId>Transverse Mercator</OperationMethodId>\\P<ParameterValue><OperationParameterId>Longitude of natural origin</OperationParameterId><Value>101.3</Value></ParameterValue><ParameterValue><OperationParameterId>Scaling factor</OperationParameterId><Value>1.00004834582</Value></ParameterValue><ParameterValue><OperationParameterId>False easting</OperationParameterId><Value>100000</Value></ParameterValue></ProjectedCoordinateSystem></Dictionary>";
        let d = s.doc_mut().expect("drawing");
        let handle = d.new_handle();
        std::sync::Arc::make_mut(&mut d.foreign).objects.push(cadcraft_doc::foreign::ForeignObject {
            handle,
            kind: "GEODATA".into(),
            tags: vec![RawTag { code: 91, value: "6".into() }, RawTag { code: 301, value: xml.into() }],
        });
        let r = run_latlon(&mut s, &json!({ "at": [100_000.0, 1_620_000.0] })).expect("latlon");
        assert_eq!(r["mode"], "grid");
        assert_eq!(r["gridFrom"], "this drawing");
        let p = &r["points"][0];
        assert!((p["lon"].as_f64().unwrap() - 101.3).abs() < 1e-9 && (14.0..15.0).contains(&p["lat"].as_f64().unwrap()));
        let utm = run_latlon(&mut s, &json!({ "at": [100_000.0, 1_620_000.0], "zone": 48 })).expect("latlon");
        assert_eq!(utm["mode"], "utm", "a zone given wins over the stated grid");
    }

    /// A drawing in UTM metres lands in Thailand with no options, its KMZ holds a KML line, and
    /// a Indian 1975 grid moves the same coordinates a few hundred metres.
    #[test]
    fn utm_drawing_exports_to_thailand() {
        let mut s = session_with_line(Vec2::new(660_000.0, 1_520_000.0), Vec2::new(661_000.0, 1_520_500.0));
        let r = run_exportkmz(&mut s, &json!({})).expect("export");
        assert_eq!(r["mode"], "utm");
        let (lat, lon) = (r["center"]["lat"].as_f64().unwrap(), r["center"]["lon"].as_f64().unwrap());
        assert!((13.0..14.5).contains(&lat) && (100.0..101.0).contains(&lon), "{lat}, {lon}");
        assert!(r["warnings"].to_string().contains("zone"), "an assumed zone is reported");
        let kml = unpack(&r);
        assert!(kml.contains("<LineString>") && kml.contains("</kml>"));
        let i75 = run_exportkmz(&mut s, &json!({ "datum": "indian1975", "zone": 47 })).expect("export");
        assert!(i75.get("warnings").is_none());
        let moved = geo::to_utm(Ellipsoid::WGS84, Zone { number: 47, south: false }, lat, lon).dist(geo::to_utm(
            Ellipsoid::WGS84,
            Zone { number: 47, south: false },
            i75["center"]["lat"].as_f64().unwrap(),
            i75["center"]["lon"].as_f64().unwrap(),
        ));
        assert!((100.0..1000.0).contains(&moved), "moved {moved} m");
    }

    /// Local coordinates need reference points; with two, each reference lands on its own
    /// latitude/longitude.
    #[test]
    fn reference_points_place_a_local_drawing() {
        let mut s = session_with_line(Vec2::new(0.0, 0.0), Vec2::new(100.0, 50.0));
        let err = run_exportkmz(&mut s, &json!({})).expect_err("local coordinates are not UTM");
        assert!(err.to_string().contains("refs"));
        let refs = json!([{ "at": [0, 0], "lat": 14.88, "lon": 102.02 }, { "at": [100, 50], "lat": 14.8805, "lon": 102.0209 }]);
        let r = run_latlon(&mut s, &json!({ "points": [[0, 0], [100, 50]], "refs": refs })).expect("latlon");
        assert_eq!(r["mode"], "points");
        assert_eq!(r["zone"], 48);
        let p = &r["points"][1];
        assert!((p["lat"].as_f64().unwrap() - 14.8805).abs() < 1e-7 && (p["lon"].as_f64().unwrap() - 102.0209).abs() < 1e-7);
        assert!(run_exportkmz(&mut s, &json!({ "refs": refs })).is_ok());
    }
}
