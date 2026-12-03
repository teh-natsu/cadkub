//! The coordinate system a drawing states for itself: the geographic location object
//! (`GEODATA`, kept from DWG and DXF files as a foreign object) with its coordinate system
//! definition (XML), as set by civil design programs. Transverse Mercator grids (UTM zones and
//! project grids) are understood.

use cadcraft_doc::Drawing;

use super::geo::{Datum, Ellipsoid, Grid};

/// A drawing's stated grid.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawingGrid {
    /// The coordinate system's name (`TM2_69`, `UTM84-47N`, …) and description.
    pub name: String,
    pub grid: Grid,
    pub datum: Datum,
    pub datum_name: &'static str,
    /// Metres per drawing unit.
    pub unit: f64,
    /// Why the definition was read with assumptions, if it was.
    pub note: Option<String>,
}

/// The text between `<tag…>` and `</tag>` from `from`, and the rest after it.
fn element<'a>(xml: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let open = xml.find(&format!("<{tag}"))?;
    let body = open + xml[open..].find('>')? + 1;
    let close = body + xml[body..].find(&format!("</{tag}>"))?;
    Some((&xml[body..close], &xml[close + tag.len() + 3..]))
}

fn text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    element(xml, tag).map(|(t, _)| t.trim())
}

/// Metres per unit of a DXF unit code (`$INSUNITS` numbering).
fn unit_metres(code: i64) -> Option<f64> {
    Some(match code {
        1 => 0.0254,
        2 => 0.3048,
        4 => 0.001,
        5 => 0.01,
        6 => 1.0,
        3 => 1609.344,
        7 => 1000.0,
        21 => 1200.0 / 3937.0,
        _ => return None,
    })
}

/// The grid a coordinate system definition (CS-Map XML) describes, if it is Transverse Mercator.
pub fn parse_definition(xml: &str) -> Option<(String, Grid, Datum, &'static str, Option<String>)> {
    let (pcs, _) = element(xml, "ProjectedCoordinateSystem")?;
    let method = text(pcs, "OperationMethodId")?;
    if !method.to_ascii_lowercase().contains("transverse mercator") {
        return None;
    }
    let mut grid = Grid { lon0: f64::NAN, lat0: 0.0, k0: 1.0, fe: 0.0, fn_: 0.0 };
    let mut rest = pcs;
    while let Some((param, after)) = element(rest, "ParameterValue") {
        rest = after;
        let (Some(id), Some(value)) = (text(param, "OperationParameterId"), text(param, "Value").and_then(|v| v.parse::<f64>().ok())) else {
            continue;
        };
        let id = id.to_ascii_lowercase();
        if id.contains("longitude") {
            grid.lon0 = value;
        } else if id.contains("latitude") {
            grid.lat0 = value;
        } else if id.contains("scal") {
            grid.k0 = value;
        } else if id.contains("easting") {
            grid.fe = value;
        } else if id.contains("northing") {
            grid.fn_ = value;
        }
    }
    if !grid.lon0.is_finite() || !(0.5..=1.5).contains(&grid.k0) {
        return None;
    }
    let name = text(pcs, "Name").unwrap_or("").to_string();
    let description = text(pcs, "Description").filter(|d| !d.is_empty());
    let name = match description {
        Some(d) if !name.is_empty() => format!("{name} ({d})"),
        Some(d) => d.to_string(),
        None => name,
    };
    let datum_id = text(pcs, "DatumId").unwrap_or("").to_ascii_uppercase().replace([' ', '_', '-'], "");
    let (datum, datum_name, note) = if datum_id.contains("WGS84") || datum_id.is_empty() && xml.contains("WGS84") {
        (Datum::WGS84, "wgs84", None)
    } else if datum_id.contains("INDIAN") && datum_id.contains("75") {
        (Datum::INDIAN_1975, "indian1975", None)
    } else {
        // Another datum: use its ellipsoid with no shift (a few hundred metres at most).
        let a = text(xml, "SemiMajorAxis").and_then(|v| v.parse::<f64>().ok());
        let b = text(xml, "SemiMinorAxis").and_then(|v| v.parse::<f64>().ok());
        let inv_f = text(xml, "InverseFlattening").and_then(|v| v.parse::<f64>().ok());
        let ellipsoid = match (a, b, inv_f) {
            (Some(a), Some(b), _) if a > b && b > 0.0 => Ellipsoid { a, f: (a - b) / a },
            (Some(a), _, Some(i)) if i > 1.0 => Ellipsoid { a, f: 1.0 / i },
            _ => Ellipsoid::WGS84,
        };
        (
            Datum { ellipsoid, to_wgs84: [0.0; 3] },
            "stated",
            Some(format!("datum {datum_id} has no known shift to WGS 84 here: positions may be off by up to a few hundred metres")),
        )
    };
    Some((name, grid, datum, datum_name, note))
}

/// The grid `d`'s geographic location object states, if it has one CadKub understands.
pub fn of(d: &Drawing) -> Option<DrawingGrid> {
    let geo = d.foreign.objects.iter().find(|o| o.kind.eq_ignore_ascii_case("GEODATA"))?;
    // The definition is group 301, continued in 303 groups when it was split.
    let xml: String = geo.tags.iter().filter(|t| t.code == 301 || t.code == 303).map(|t| t.value.as_str()).collect();
    let xml = xml.replace("\\P", "\n");
    let (name, grid, datum, datum_name, note) = parse_definition(&xml)?;
    let group = |code: i32| geo.tags.iter().find(|t| t.code == code).map(|t| t.value.trim());
    // Group 91: the drawing's horizontal unit; group 40: its scale to the grid.
    let unit = group(91).and_then(|v| v.parse::<i64>().ok()).and_then(unit_metres).unwrap_or(1.0)
        * group(40).and_then(|v| v.parse::<f64>().ok()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
    Some(DrawingGrid { name, grid, datum, datum_name, unit, note })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project Transverse Mercator definition as civil design programs write it: its central
    /// meridian, scale and false origin are read, and its datum is WGS 84.
    #[test]
    fn reads_a_project_transverse_mercator_grid() {
        let xml = r#"<Dictionary><ProjectedCoordinateSystem id="P1"><Name>P1</Name><Description>Road grid</Description>
            <DatumId>WGS84</DatumId><Conversion><Projection><OperationMethodId>Transverse Mercator</OperationMethodId>
            <ParameterValue><OperationParameterId>Longitude of natural origin</OperationParameterId><Value uom="degree">101.3</Value></ParameterValue>
            <ParameterValue><OperationParameterId>Latitude of false origin</OperationParameterId><Value uom="degree">0</Value></ParameterValue>
            <ParameterValue><OperationParameterId>Scaling factor for coord differences</OperationParameterId><Value uom="unity">1.00004834582</Value></ParameterValue>
            <ParameterValue><OperationParameterId>False easting</OperationParameterId><Value uom="Meter">100000</Value></ParameterValue>
            <ParameterValue><OperationParameterId>False northing</OperationParameterId><Value uom="Meter">0</Value></ParameterValue>
            </Projection></Conversion></ProjectedCoordinateSystem></Dictionary>"#;
        let (name, grid, datum, _, note) = parse_definition(xml).expect("a TM grid");
        assert!(name.contains("P1") && name.contains("Road grid"));
        assert_eq!(grid, Grid { lon0: 101.3, lat0: 0.0, k0: 1.000_048_345_82, fe: 100_000.0, fn_: 0.0 });
        assert_eq!(datum, Datum::WGS84);
        assert!(note.is_none());
        assert!(parse_definition(&xml.replace("Transverse Mercator", "Lambert Conformal Conic")).is_none());
    }
}
