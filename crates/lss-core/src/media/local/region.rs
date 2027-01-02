use serde::Serialize;
use std::str::FromStr;

/// Normalized rectangle with a top-left origin, validated before spawning ffmpeg.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Region {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl FromStr for Region {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        const BAD: &str = "expected x,y,width,height inside [0,1] with positive width and height";
        let mut parts = raw.split(',');
        let mut value = || {
            parts
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| (0.0..=1.0).contains(v))
                .ok_or(BAD)
        };
        let [x, y, width, height] = [value()?, value()?, value()?, value()?];
        if parts.next().is_some()
            || !(x < x + width && x + width <= 1.0 && y < y + height && y + height <= 1.0)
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

// Scale decimal inputs together before adding, and divide only after multiplying
// by the frame dimension. Otherwise ceil(10 * (0.1 + 0.2)) is 4, and
// floor(100 * 0.29) is 28. Never snap a genuine fractional edge to a grid.
fn pixel_edge(dimension: &str, start: f64, span: f64) -> String {
    let mut scale = 1.0;
    // Up to 15 decimal places, the scaled coordinates are exact f64 integers.
    for _ in 0..=15 {
        let a = (start * scale).round();
        let b = (span * scale).round();
        if a / scale == start && b / scale == span {
            return format!("{dimension}*{}/{scale}", a + b);
        }
        scale *= 10.0;
    }
    // Keep the original precision for coordinates finer than this grid.
    format!("{dimension}*{}", start + span)
}

impl Region {
    pub(super) fn filter(self) -> String {
        let x = pixel_edge("iw", self.x, 0.0);
        let y = pixel_edge("ih", self.y, 0.0);
        let right = pixel_edge("iw", self.x, self.width);
        let bottom = pixel_edge("ih", self.y, self.height);
        format!(
            "crop='max(1,ceil({right})-floor({x}))':'max(1,ceil({bottom})-floor({y}))':floor({x}):floor({y}):exact=1,"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!("0,0,1,1".parse::<Region>().is_ok());
    }
}
