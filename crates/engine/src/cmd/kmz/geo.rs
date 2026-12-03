//! Map coordinates for KMZ export: UTM grid ↔ latitude/longitude on an ellipsoid (the
//! transverse Mercator series), datum shifts through earth-centred coordinates, and a
//! similarity fit that places a drawing on the map from reference points.

use cadcraft_geom::Vec2;

/// An earth ellipsoid: semi-major axis (metres) and flattening.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ellipsoid {
    pub a: f64,
    pub f: f64,
}

impl Ellipsoid {
    pub const WGS84: Ellipsoid = Ellipsoid { a: 6_378_137.0, f: 1.0 / 298.257_223_563 };
    /// Everest 1830 (1937 adjustment), the ellipsoid of Indian 1975.
    pub const EVEREST_1830: Ellipsoid = Ellipsoid { a: 6_377_276.345, f: 1.0 / 300.8017 };

    fn e2(self) -> f64 {
        self.f * (2.0 - self.f)
    }
}

/// A geodetic datum: its ellipsoid and the shift (metres, earth-centred X, Y, Z) that takes its
/// coordinates to WGS 84.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Datum {
    pub ellipsoid: Ellipsoid,
    pub to_wgs84: [f64; 3],
}

impl Datum {
    pub const WGS84: Datum = Datum { ellipsoid: Ellipsoid::WGS84, to_wgs84: [0.0; 3] };
    /// Indian 1975 with the mean three-parameter shift published for Thailand.
    pub const INDIAN_1975: Datum = Datum { ellipsoid: Ellipsoid::EVEREST_1830, to_wgs84: [209.0, 818.0, 290.0] };

    /// Latitude/longitude (degrees) on this datum → WGS 84.
    pub fn to_wgs84(self, lat: f64, lon: f64) -> (f64, f64) {
        if self.to_wgs84 == [0.0; 3] && self.ellipsoid == Ellipsoid::WGS84 {
            return (lat, lon);
        }
        let [x, y, z] = to_ecef(self.ellipsoid, lat, lon);
        let [dx, dy, dz] = self.to_wgs84;
        from_ecef(Ellipsoid::WGS84, [x + dx, y + dy, z + dz])
    }

    /// WGS 84 latitude/longitude (degrees) → this datum.
    #[cfg(test)]
    pub fn wgs84_to_datum(self, lat: f64, lon: f64) -> (f64, f64) {
        if self.to_wgs84 == [0.0; 3] && self.ellipsoid == Ellipsoid::WGS84 {
            return (lat, lon);
        }
        let [x, y, z] = to_ecef(Ellipsoid::WGS84, lat, lon);
        let [dx, dy, dz] = self.to_wgs84;
        from_ecef(self.ellipsoid, [x - dx, y - dy, z - dz])
    }
}

/// Earth-centred coordinates of a point on the ellipsoid surface (height 0).
fn to_ecef(e: Ellipsoid, lat: f64, lon: f64) -> [f64; 3] {
    let (phi, lam) = (lat.to_radians(), lon.to_radians());
    let e2 = e.e2();
    let n = e.a / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    [n * phi.cos() * lam.cos(), n * phi.cos() * lam.sin(), n * (1.0 - e2) * phi.sin()]
}

/// Latitude/longitude (degrees) of earth-centred coordinates; the height is dropped.
fn from_ecef(e: Ellipsoid, [x, y, z]: [f64; 3]) -> (f64, f64) {
    let e2 = e.e2();
    let p = x.hypot(y);
    let lon = y.atan2(x);
    let mut lat = z.atan2(p * (1.0 - e2));
    for _ in 0..8 {
        let n = e.a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
        let h = p / lat.cos() - n;
        lat = z.atan2(p * (1.0 - e2 * n / (n + h)));
    }
    (lat.to_degrees(), lon.to_degrees())
}

/// A UTM zone (1–60) and hemisphere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub number: u8,
    pub south: bool,
}

const K0: f64 = 0.9996;
const FALSE_EASTING: f64 = 500_000.0;
const FALSE_NORTHING_SOUTH: f64 = 10_000_000.0;

impl Zone {
    /// The zone whose strip holds `lon` (degrees), in the hemisphere of `lat`.
    pub fn of(lat: f64, lon: f64) -> Zone {
        let n = (((lon + 180.0) / 6.0).floor() as i64).rem_euclid(60) + 1;
        Zone { number: n as u8, south: lat < 0.0 }
    }
}

/// A Transverse Mercator grid: UTM zones and the project grids (such as Thai highway grids) that
/// move the central meridian and scale the grid to the site's ground level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// Central meridian and latitude of origin, degrees.
    pub lon0: f64,
    pub lat0: f64,
    /// Scale factor on the central meridian.
    pub k0: f64,
    /// False easting and northing, metres.
    pub fe: f64,
    pub fn_: f64,
}

impl From<Zone> for Grid {
    fn from(z: Zone) -> Grid {
        Grid { lon0: f64::from(z.number) * 6.0 - 183.0, lat0: 0.0, k0: K0, fe: FALSE_EASTING, fn_: if z.south { FALSE_NORTHING_SOUTH } else { 0.0 } }
    }
}

/// Meridian arc length from the equator to latitude `phi` (radians).
fn meridian_arc(e: Ellipsoid, phi: f64) -> f64 {
    let e2 = e.e2();
    let (e4, e6) = (e2 * e2, e2 * e2 * e2);
    e.a * ((1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * phi - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * phi).sin()
        + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * phi).sin()
        - (35.0 * e6 / 3072.0) * (6.0 * phi).sin())
}

/// Latitude/longitude (degrees) → easting and northing (metres) on a UTM zone or other grid.
pub fn to_utm(e: Ellipsoid, grid: impl Into<Grid>, lat: f64, lon: f64) -> Vec2 {
    let g: Grid = grid.into();
    let e2 = e.e2();
    let ep2 = e2 / (1.0 - e2);
    let phi = lat.to_radians();
    let (s, c) = phi.sin_cos();
    let n = e.a / (1.0 - e2 * s * s).sqrt();
    let t = (s / c).powi(2);
    let cc = ep2 * c * c;
    let mut dl = (lon - g.lon0).to_radians();
    dl = (dl + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
    let a = c * dl;
    let m = meridian_arc(e, phi) - meridian_arc(e, g.lat0.to_radians());
    let x = g.k0 * n * (a + (1.0 - t + cc) * a.powi(3) / 6.0 + (5.0 - 18.0 * t + t * t + 72.0 * cc - 58.0 * ep2) * a.powi(5) / 120.0);
    let y = g.k0
        * (m + n
            * (s / c)
            * (a * a / 2.0
                + (5.0 - t + 9.0 * cc + 4.0 * cc * cc) * a.powi(4) / 24.0
                + (61.0 - 58.0 * t + t * t + 600.0 * cc - 330.0 * ep2) * a.powi(6) / 720.0));
    Vec2::new(x + g.fe, y + g.fn_)
}

/// Easting and northing (metres) on a UTM zone or other grid → latitude/longitude (degrees).
pub fn from_utm(e: Ellipsoid, grid: impl Into<Grid>, p: Vec2) -> (f64, f64) {
    let g: Grid = grid.into();
    let e2 = e.e2();
    let ep2 = e2 / (1.0 - e2);
    let x = p.x - g.fe;
    let m = (p.y - g.fn_) / g.k0 + meridian_arc(e, g.lat0.to_radians());
    let mu = m / (e.a * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0));
    let r = (1.0 - e2).sqrt();
    let e1 = (1.0 - r) / (1.0 + r);
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();
    let (s, c) = phi1.sin_cos();
    let c1 = ep2 * c * c;
    let t1 = (s / c).powi(2);
    let w = 1.0 - e2 * s * s;
    let n1 = e.a / w.sqrt();
    let r1 = e.a * (1.0 - e2) / w.powf(1.5);
    let d = x / (n1 * g.k0);
    let lat = phi1
        - (n1 * s / c / r1)
            * (d * d / 2.0 - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d.powi(4) / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1) * d.powi(6) / 720.0);
    let lon = g.lon0.to_radians()
        + (d - (1.0 + 2.0 * t1 + c1) * d.powi(3) / 6.0
            + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1) * d.powi(5) / 120.0)
            / c;
    (lat.to_degrees(), lon.to_degrees())
}

/// A similarity transform (uniform scale, rotation, shift): `q = s·R·p + t`, stored as
/// `q.x = a·p.x − b·p.y + tx`, `q.y = b·p.x + a·p.y + ty`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Similarity {
    pub a: f64,
    pub b: f64,
    pub t: Vec2,
}

impl Similarity {
    pub fn apply(&self, p: Vec2) -> Vec2 {
        Vec2::new(self.a * p.x - self.b * p.y + self.t.x, self.b * p.x + self.a * p.y + self.t.y)
    }

    /// The scale factor (target units per source unit).
    pub fn scale(&self) -> f64 {
        self.a.hypot(self.b)
    }

    /// The rotation, degrees counter-clockwise.
    pub fn rotation(&self) -> f64 {
        self.b.atan2(self.a).to_degrees()
    }

    /// The least-squares fit taking each `from` to its `to` (exact for two points). `None` when
    /// fewer than two pairs are given or the `from` points coincide.
    pub fn fit(pairs: &[(Vec2, Vec2)]) -> Option<Similarity> {
        if pairs.len() < 2 {
            return None;
        }
        let k = pairs.len() as f64;
        let cf = pairs.iter().fold(Vec2::ZERO, |s, (p, _)| s + *p) * (1.0 / k);
        let ct = pairs.iter().fold(Vec2::ZERO, |s, (_, q)| s + *q) * (1.0 / k);
        let (mut sxx, mut sa, mut sb) = (0.0, 0.0, 0.0);
        for (p, q) in pairs {
            let (p, q) = (*p - cf, *q - ct);
            sxx += p.x * p.x + p.y * p.y;
            sa += p.x * q.x + p.y * q.y;
            sb += p.x * q.y - p.y * q.x;
        }
        if sxx <= 1e-18 {
            return None;
        }
        let (a, b) = (sa / sxx, sb / sxx);
        let rotated = Vec2::new(a * cf.x - b * cf.y, b * cf.x + a * cf.y);
        Some(Similarity { a, b, t: ct - rotated })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid point round-trips through latitude/longitude to well under a millimetre, across
    /// the zone and in both hemispheres.
    #[test]
    fn utm_round_trips() {
        for (zone, p) in [
            (Zone { number: 47, south: false }, Vec2::new(670_000.0, 1_520_000.0)),
            (Zone { number: 47, south: false }, Vec2::new(180_000.0, 2_200_000.0)),
            (Zone { number: 48, south: false }, Vec2::new(830_000.0, 1_100_000.0)),
            (Zone { number: 56, south: true }, Vec2::new(334_000.0, 6_250_000.0)),
        ] {
            for e in [Ellipsoid::WGS84, Ellipsoid::EVEREST_1830] {
                let (lat, lon) = from_utm(e, zone, p);
                let back = to_utm(e, zone, lat, lon);
                assert!(back.dist(p) < 1e-3, "{p:?} came back as {back:?}");
            }
        }
    }

    /// A point on a zone's central meridian sits at the false easting, and a point east of it
    /// has a larger easting: the zone's meridian and the sense of the grid are right.
    #[test]
    fn utm_follows_the_zone_meridian() {
        let z = Zone::of(13.75, 100.5);
        assert_eq!(z, Zone { number: 47, south: false });
        let centre = to_utm(Ellipsoid::WGS84, z, 13.75, 99.0);
        assert!((centre.x - 500_000.0).abs() < 1e-6);
        assert!(to_utm(Ellipsoid::WGS84, z, 13.75, 100.5).x > centre.x);
        assert_eq!(Zone::of(-33.9, 151.2), Zone { number: 56, south: true });
    }

    /// The Indian 1975 shift moves Thai coordinates by a few hundred metres and back again.
    #[test]
    fn indian_1975_shift_round_trips() {
        let (lat, lon) = Datum::INDIAN_1975.to_wgs84(13.75, 100.5);
        let moved = to_utm(Ellipsoid::WGS84, Zone::of(lat, lon), lat, lon).dist(to_utm(Ellipsoid::WGS84, Zone::of(lat, lon), 13.75, 100.5));
        assert!((100.0..1000.0).contains(&moved), "moved {moved} m");
        let (lat2, lon2) = Datum::INDIAN_1975.wgs84_to_datum(lat, lon);
        assert!((lat2 - 13.75).abs() < 1e-6 && (lon2 - 100.5).abs() < 1e-6, "{lat2}, {lon2}");
    }

    /// Two reference pairs fix scale, rotation and shift; a third point lands where the same
    /// transform puts it.
    #[test]
    fn similarity_fits_reference_points() {
        let truth = Similarity { a: 0.8, b: 0.6, t: Vec2::new(650_000.0, 1_500_000.0) };
        let pts = [Vec2::new(0.0, 0.0), Vec2::new(100.0, 20.0), Vec2::new(-40.0, 75.0)];
        let fit = Similarity::fit(&pts.iter().take(2).map(|p| (*p, truth.apply(*p))).collect::<Vec<_>>()).expect("fit");
        assert!(fit.apply(pts[2]).dist(truth.apply(pts[2])) < 1e-6);
        assert!(Similarity::fit(&[(Vec2::ZERO, Vec2::ZERO), (Vec2::ZERO, Vec2::new(1.0, 0.0))]).is_none());
    }
}
