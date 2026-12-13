use app_core::danmaku::{Advanced, Coordinate, Layer, Polyline, Trajectory};
use serde_json::Value;

pub(super) fn parse_advanced(content: &str, layer: Layer) -> Option<Advanced> {
    let values: Vec<Value> = serde_json::from_str(content)
        .or_else(|_| serde_json::from_str(&content.replace('\n', "\\n").replace('\r', "\\r")))
        .ok()?;
    let number = |index| {
        let value: &Value = values.get(index)?;
        value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .filter(|value: &f64| value.is_finite())
    };
    let coordinate = |index| {
        let value = number(index)?;
        if value > 0. && value < 1. {
            Some(Coordinate::Relative(value as f32))
        } else {
            absolute(value).map(Coordinate::Absolute)
        }
    };
    let trajectory = match values.get(14).and_then(Value::as_str).map(str::trim) {
        Some(path) if !path.is_empty() => Trajectory::Path(parse_path(path)?),
        _ => {
            let (x, end_x) = endpoints(coordinate(0), coordinate(7));
            let (y, end_y) = endpoints(coordinate(1), coordinate(8));
            Trajectory::Line { from: [x, y], to: [end_x, end_y] }
        }
    };
    let alpha_at = |value: &str| {
        value
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|alpha| alpha.is_finite())
            .map(|alpha| alpha.clamp(0., 1.))
    };
    let alpha = if let Some(raw) = values.get(2)?.as_str() {
        if let Some((start, end)) = raw.split_once('-') {
            (alpha_at(start)?, alpha_at(end)?)
        } else {
            let alpha = alpha_at(raw)?;
            (alpha, alpha)
        }
    } else {
        let alpha = number(2)?.clamp(0., 1.) as f32;
        (alpha, alpha)
    };
    let duration = number(3).filter(|duration| *duration > 0.)?;
    let text = values.get(4)?.as_str()?.trim_end();
    if text.trim().is_empty() {
        return None;
    }
    let flag = |index, default| match values.get(index) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(raw)) if raw.trim().eq_ignore_ascii_case("true") => true,
        Some(_) => number(index) == Some(1.),
        None => default,
    };
    let family = values
        .get(12)
        .and_then(Value::as_str)
        .map(|name| name.trim().trim_matches(['\'', '"']).trim())
        .filter(|name| !name.is_empty() && !name.contains(char::is_control))
        .map(str::to_owned);
    let degrees = |index| (number(index).unwrap_or(0.) % 360.) as f32;
    Some(Advanced {
        layer,
        text: text.replace("\r\n", "\n").replace('\r', "\n"),
        family,
        trajectory,
        alpha,
        duration,
        travel: (number(9).map_or(0.5, |time| time / 1000.)).max(0.),
        delay: number(10).map_or(0., |time| time / 1000.).max(0.),
        ease_in: flag(13, false),
        outline: flag(11, true),
        rotation: degrees(5),
        horizontal_scale: degrees(6).to_radians().cos(),
    })
}

fn endpoints(start: Option<Coordinate>, end: Option<Coordinate>) -> (Coordinate, Coordinate) {
    let start = start.or(end).unwrap_or(Coordinate::Absolute(0.));
    (start, end.unwrap_or(start))
}

fn absolute(value: f64) -> Option<f32> {
    let value = value as f32;
    value.is_finite().then_some(value)
}

fn parse_path(raw: &str) -> Option<Polyline> {
    let coordinate = |s: &str| absolute(s.trim().parse().ok()?);
    let points = raw
        .strip_prefix('M')?
        .split('L')
        .map(|pair| {
            let (x, y) = pair.split_once(',')?;
            Some([coordinate(x)?, coordinate(y)?])
        })
        .collect::<Option<Vec<_>>>()?;
    Polyline::new(points)
}
