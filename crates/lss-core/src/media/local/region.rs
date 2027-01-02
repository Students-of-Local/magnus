use serde::Serialize;
use std::str::FromStr;

const UNIT: u64 = 1_000_000_000_000_000_000;
const BAD: &str =
    "expected x,y,width,height inside [0,1] with positive spans and at most 18 decimal places";

/// Exact normalized coordinate in units of 10^-18.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(into = "f64")]
struct Fraction(u64);

impl From<Fraction> for f64 {
    fn from(value: Fraction) -> Self {
        format!("{}e-18", value.0).parse().expect("decimal u64")
    }
}

fn fraction(raw: &str) -> Option<Fraction> {
    let raw = raw.strip_prefix('+').unwrap_or(raw);
    let (mantissa, exponent) = match raw.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (raw, 0),
    };
    let (whole, decimal) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if mantissa.is_empty() || mantissa == "." {
        return None;
    }
    let digits = format!("{whole}{decimal}");
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = digits.trim_end_matches('0');
    if trimmed.is_empty() {
        return Some(Fraction(0));
    }
    let power = 18 + i64::from(exponent) + whole.len() as i64 - trimmed.len() as i64;
    let scale = 10_u64.checked_pow(power.try_into().ok()?)?;
    let units = trimmed.parse::<u64>().ok()?.checked_mul(scale)?;
    (units <= UNIT).then_some(Fraction(units))
}

/// Normalized rectangle with a top-left origin, validated before spawning ffmpeg.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    x: Fraction,
    y: Fraction,
    width: Fraction,
    height: Fraction,
}

impl Serialize for Region {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let fields = [self.x, self.y, self.width, self.height];
        // Keep numeric fields for existing readers. Include a replayable CLI
        // argument when a binary64 consumer could round away a pixel boundary.
        let precise = fields.iter().any(|field| field.0 % 1000 != 0);
        let mut out = serializer.serialize_struct("Region", if precise { 5 } else { 4 })?;
        for (name, field) in ["x", "y", "width", "height"].into_iter().zip(fields) {
            out.serialize_field(name, &field)?;
        }
        if precise {
            out.serialize_field(
                "exact",
                &fields.map(|field| format!("{}e-18", field.0)).join(","),
            )?;
        }
        out.end()
    }
}

impl FromStr for Region {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let mut parts = raw.split(',');
        let mut value = || parts.next().and_then(fraction).ok_or(BAD);
        let [x, y, width, height] = [value()?, value()?, value()?, value()?];
        if parts.next().is_some()
            || width.0 == 0
            || height.0 == 0
            || x.0 + width.0 > UNIT
            || y.0 + height.0 > UNIT
        {
            return Err(BAD);
        }
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }
}

// FFmpeg evaluates expressions in binary64. Multiply six decimal digits at a
// time so even an i32 dimension keeps each integer intermediate below 2^53.
// Round the carry in the same direction at every step: for integer a and
// positive integer b, floor((a + floor(x))/b) == floor((a + x)/b), likewise ceil.
fn pixel_edge(dimension: &str, mut units: u64, round: &str) -> String {
    if units == UNIT {
        return dimension.to_owned();
    }
    let mut carry = "0".to_owned();
    for _ in 0..3 {
        let chunk = units % 1_000_000;
        units /= 1_000_000;
        if chunk != 0 || carry != "0" {
            carry = format!("{round}(({dimension}*{chunk}+{carry})/1000000)");
        }
    }
    carry
}

impl Region {
    pub(super) fn filter(self) -> String {
        let x = pixel_edge("iw", self.x.0, "floor");
        let y = pixel_edge("ih", self.y.0, "floor");
        let right = pixel_edge("iw", self.x.0 + self.width.0, "ceil");
        let bottom = pixel_edge("ih", self.y.0 + self.height.0, "ceil");
        format!("crop='{right}-{x}':'{bottom}-{y}':{x}:{y}:exact=1,")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_replays_without_rounding_a_fraction_to_one() {
        let r: Region = "0.999999999999999999,0,1e-18,1".parse().unwrap();
        let result = serde_json::to_value(r).unwrap();
        assert_eq!(
            result["exact"].as_str().unwrap().parse::<Region>().unwrap(),
            r
        );
    }

    #[test]
    fn rectangle_is_nonempty_finite_and_inside_frame() {
        for invalid in [
            "",
            "0,0,1",
            "0,0,1,1,0",
            "-1,0,1,1",
            "0,0,0,1",
            "0,0,1,0",
            "0.6,0,0.5,1",
            "0,0.5,1,0.6",
            "0.5,0,0.5000000000000001,1",
            "0,0.5,1,0.5000000000000001",
            "1e-19,0,0.1,1",
            "0,0,1e2147483647,1",
            "0,0,1e-2147483648,1",
            "0,0,..,1",
            "NaN,0,1,1",
            "0,0,inf,1",
            "0,0,1,1;scale=2",
        ] {
            assert!(invalid.parse::<Region>().is_err(), "{invalid}");
        }
        let r: Region = "0.5,0,0.5,1".parse().unwrap();
        assert_eq!(
            serde_json::to_value(r).unwrap(),
            serde_json::json!({"x":0.5,"y":0.0,"width":0.5,"height":1.0})
        );
        for area in [
            "0,0,1,1",
            "0.1,0.1,0.9,0.9",
            "999999999999999999e-18,0,1e-18,1",
            "0,0,1.00000000000000000000,1",
        ] {
            assert!(area.parse::<Region>().is_ok(), "{area}");
        }
    }
}
