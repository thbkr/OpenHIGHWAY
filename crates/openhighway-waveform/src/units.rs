//! Units of time axes.

/// Name and power of ten, largest first.
const TIME_UNITS: [(&str, i32); 6] = [
    ("s", 0),
    ("ms", -3),
    ("us", -6),
    ("ns", -9),
    ("ps", -12),
    ("fs", -15),
];

/// Unit in which a duration has at least two digits, so that axes have readable numbers. Never one
/// below `finest`, a power of ten.
pub(crate) fn time_unit(seconds: f64, finest: i32) -> (&'static str, i32) {
    let usable = TIME_UNITS
        .iter()
        .filter(|(_, exponent)| *exponent >= finest);
    let fits = |exponent: i32| seconds >= 10f64.powi(exponent) * 9.999;
    let mut last = TIME_UNITS[0];
    for unit in usable {
        last = *unit;
        if fits(unit.1) {
            break;
        }
    }
    last
}

/// Multiplies by a power of ten. Divides by negative ones: unlike `1e-3`, `1e3` is exact, and so
/// the result is the closest number to the true one.
pub(crate) fn scale(value: f64, exponent: i32) -> f64 {
    if exponent < 0 {
        value / 10f64.powi(-exponent)
    } else {
        value * 10f64.powi(exponent)
    }
}
