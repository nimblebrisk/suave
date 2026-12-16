// SPDX-License-Identifier: GPL-3.0-or-later
//! The launcher's calculator ("2*(3+4)", "15% of 80") and unit conversion ("5 km in miles").

/// The answer to `input`, if it is a sum or a conversion.
pub fn answer(input: &str) -> Option<String> {
    let text = input.trim().trim_start_matches('=').trim().to_lowercase();
    convert(&text).or_else(|| {
        // A bare number or a word isn't a question.
        let asked = input.trim().starts_with('=')
            || (text.chars().any(|c| c.is_ascii_digit()) || text.contains("pi"))
                && (text.contains(['+', '*', '/', '^', '(', '%']) || text.trim_start_matches('-').contains('-') || text.contains(" of ") || text.contains(" x "));
        if !asked {
            return None;
        }
        evaluate(&text).map(number)
    })
}

/// Up to ten significant digits, without trailing zeros.
fn number(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let magnitude = v.abs().log10().floor() as i32;
    if !(-7..15).contains(&magnitude) {
        return format!("{v:.6e}");
    }
    let decimals = (9 - magnitude).clamp(0, 12) as usize;
    let s = format!("{v:.decimals$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

pub fn evaluate(text: &str) -> Option<f64> {
    let text = text.replace(" of ", "*").replace(" x ", "*").replace('×', "*").replace('÷', "/");
    let mut p = Parser { chars: text.chars().filter(|c| !c.is_whitespace()).collect(), at: 0, depth: 0 };
    let v = p.sum()?;
    (p.at == p.chars.len() && v.is_finite()).then_some(v)
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    depth: u32,
}

impl Parser {
    fn eat(&mut self, c: char) -> bool {
        let hit = self.chars.get(self.at) == Some(&c);
        self.at += usize::from(hit);
        hit
    }

    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        loop {
            if self.eat('+') {
                v += self.product()?;
            } else if self.eat('-') {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut v = self.signed()?;
        loop {
            if self.eat('*') {
                v *= self.signed()?;
            } else if self.eat('/') {
                v /= self.signed()?;
            } else if self.chars.get(self.at) == Some(&'(') {
                v *= self.signed()?;
            } else {
                return Some(v);
            }
        }
    }

    fn signed(&mut self) -> Option<f64> {
        // Bounded, so a long run of signs or brackets can't overflow the stack.
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let v = if self.eat('-') {
            -self.signed()?
        } else if self.eat('+') {
            self.signed()?
        } else {
            self.power()?
        };
        self.depth -= 1;
        Some(v)
    }

    fn power(&mut self) -> Option<f64> {
        let mut v = self.atom()?;
        while self.eat('%') {
            v /= 100.0;
        }
        if self.eat('^') {
            v = v.powf(self.signed()?);
        }
        Some(v)
    }

    fn atom(&mut self) -> Option<f64> {
        if self.eat('(') {
            let v = self.sum()?;
            // A missing closing bracket at the end is fine while typing.
            return (self.eat(')') || self.at == self.chars.len()).then_some(v);
        }
        let start = self.at;
        if self.chars.get(self.at).is_some_and(|c| c.is_alphabetic()) {
            while self.chars.get(self.at).is_some_and(|c| c.is_alphabetic()) {
                self.at += 1;
            }
            let name: String = self.chars[start..self.at].iter().collect();
            let f: fn(f64) -> f64 = match name.as_str() {
                "pi" => return Some(std::f64::consts::PI),
                "sqrt" => f64::sqrt,
                "sin" => f64::sin,
                "cos" => f64::cos,
                "tan" => f64::tan,
                "ln" => f64::ln,
                "log" => f64::log10,
                "abs" => f64::abs,
                "round" => f64::round,
                _ => return None,
            };
            return self.signed().map(f);
        }
        while self.chars.get(self.at).is_some_and(|c| c.is_ascii_digit() || *c == '.' || *c == ',') {
            self.at += 1;
        }
        // Commas group thousands: 1,000,000.
        let s: String = self.chars[start..self.at].iter().filter(|c| **c != ',').collect();
        s.parse().ok()
    }
}

/// Unit names, the quantity they measure, and their size in its base unit.
const UNITS: &[(&[&str], &str, f64)] = &[
    (&["mm", "millimeter", "millimeters"], "length", 0.001),
    (&["cm", "centimeter", "centimeters"], "length", 0.01),
    (&["m", "meter", "meters", "metre", "metres"], "length", 1.0),
    (&["km", "kilometer", "kilometers", "kilometre", "kilometres"], "length", 1000.0),
    (&["in", "inch", "inches", "\""], "length", 0.0254),
    (&["ft", "foot", "feet", "'"], "length", 0.3048),
    (&["yd", "yard", "yards"], "length", 0.9144),
    (&["mi", "mile", "miles"], "length", 1609.344),
    (&["mg", "milligram", "milligrams"], "mass", 0.000001),
    (&["g", "gram", "grams"], "mass", 0.001),
    (&["kg", "kilo", "kilos", "kilogram", "kilograms"], "mass", 1.0),
    (&["t", "tonne", "tonnes"], "mass", 1000.0),
    (&["oz", "ounce", "ounces"], "mass", 0.028349523125),
    (&["lb", "lbs", "pound", "pounds"], "mass", 0.45359237),
    (&["st", "stone"], "mass", 6.35029318),
    (&["ml", "milliliter", "milliliters"], "volume", 0.001),
    (&["l", "liter", "liters", "litre", "litres"], "volume", 1.0),
    (&["tsp", "teaspoon", "teaspoons"], "volume", 0.00492892159375),
    (&["tbsp", "tablespoon", "tablespoons"], "volume", 0.01478676478125),
    (&["cup", "cups"], "volume", 0.2365882365),
    (&["pt", "pint", "pints"], "volume", 0.473176473),
    (&["qt", "quart", "quarts"], "volume", 0.946352946),
    (&["gal", "gallon", "gallons"], "volume", 3.785411784),
    (&["m/s"], "speed", 1.0),
    (&["km/h", "kmh", "kph"], "speed", 1.0 / 3.6),
    (&["mph"], "speed", 0.44704),
    (&["kn", "knot", "knots"], "speed", 0.514444),
    (&["b", "byte", "bytes"], "data", 1.0),
    (&["kb"], "data", 1e3),
    (&["mb"], "data", 1e6),
    (&["gb"], "data", 1e9),
    (&["tb"], "data", 1e12),
    (&["kib"], "data", 1024.0),
    (&["mib"], "data", 1048576.0),
    (&["gib"], "data", 1073741824.0),
    (&["tib"], "data", 1099511627776.0),
    (&["s", "sec", "secs", "second", "seconds"], "time", 1.0),
    (&["min", "mins", "minute", "minutes"], "time", 60.0),
    (&["h", "hr", "hrs", "hour", "hours"], "time", 3600.0),
    (&["day", "days"], "time", 86400.0),
    (&["week", "weeks"], "time", 604800.0),
    (&["year", "years"], "time", 31557600.0),
    (&["m2", "sqm"], "area", 1.0),
    (&["km2"], "area", 1e6),
    (&["ft2", "sqft"], "area", 0.09290304),
    (&["acre", "acres"], "area", 4046.8564224),
    (&["ha", "hectare", "hectares"], "area", 10000.0),
];

fn temperature(unit: &str) -> Option<&'static str> {
    match unit {
        "c" | "°c" | "celsius" => Some("°C"),
        "f" | "°f" | "fahrenheit" => Some("°F"),
        "k" | "kelvin" => Some("K"),
        _ => None,
    }
}

fn convert(text: &str) -> Option<String> {
    let (left, to) = [" to ", " in ", " into "].iter().find_map(|sep| text.rsplit_once(sep))?;
    let left = left.trim();
    let split = left.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | ' ' | '+' | '*' | '/')))?;
    let (amount, from) = left.split_at(split);
    let amount = evaluate(amount.trim())?;
    let (from, to) = (from.trim(), to.trim());
    if let (Some(a), Some(b)) = (temperature(from), temperature(to)) {
        let celsius = match a {
            "°F" => (amount - 32.0) * 5.0 / 9.0,
            "K" => amount - 273.15,
            _ => amount,
        };
        let out = match b {
            "°F" => celsius * 9.0 / 5.0 + 32.0,
            "K" => celsius + 273.15,
            _ => celsius,
        };
        return Some(format!("{} {b}", number((out * 1e6).round() / 1e6)));
    }
    let find = |name: &str| UNITS.iter().find(|(names, _, _)| names.contains(&name));
    let (a, b) = (find(from)?, find(to)?);
    (a.1 == b.1).then(|| format!("{} {to}", number(amount * a.2 / b.2)))
}

#[cfg(test)]
mod tests {
    use super::answer;

    fn is(input: &str, out: &str) {
        assert_eq!(answer(input).as_deref(), Some(out), "{input}");
    }

    #[test]
    fn sums() {
        is("2+3*4", "14");
        is("(2+3)*4", "20");
        is("2^3^2", "512");
        is("10/4", "2.5");
        is("15% of 80", "12");
        is("0.1+0.2", "0.3");
        is("sqrt(16)+1", "5");
        is("1,000*3", "3000");
        is("-4 + 1", "-3");
        is("=7", "7");
        is("3 x 4", "12");
    }

    #[test]
    fn not_sums() {
        for text in ["firefox", "7", "-7", "1/0", "2+", "gtk4-demo", "x-ray", "", "(((((", &"(".repeat(5000)] {
            assert_eq!(answer(text), None, "{text}");
        }
    }

    #[test]
    fn conversions() {
        is("5 km in m", "5000 m");
        is("1 mile to km", "1.609344 km");
        is("100 c to f", "212 °F");
        is("32f in c", "0 °C");
        is("2 gib to mib", "2048 mib");
        is("90 minutes in hours", "1.5 hours");
        is("12 in to cm", "30.48 cm");
        assert_eq!(answer("5 km in kg"), None);
    }
}
