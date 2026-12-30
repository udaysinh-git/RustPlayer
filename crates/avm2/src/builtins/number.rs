//! Number, int, uint and Math.

use super::{arg, number_arg};
use crate::value::{Str, Value, is_space, number_to_string, wrap_i32};
use crate::vm::{Res, Vm};

pub fn register(vm: &mut Vm) {
    vm.core.number = vm
        .define("", "Number", "Object")
        .construct(to_number)
        .call(to_number)
        .method("toString", to_string)
        .method("valueOf", value_of)
        .method("toFixed", to_fixed)
        .method("toExponential", to_exponential)
        .method("toPrecision", to_precision)
        .proto("toLocaleString", to_string)
        .constant("MAX_VALUE", f64::MAX)
        .constant("MIN_VALUE", 5e-324)
        .constant("NaN", f64::NAN)
        .constant("NEGATIVE_INFINITY", f64::NEG_INFINITY)
        .constant("POSITIVE_INFINITY", f64::INFINITY)
        .build();
    vm.core.int = vm
        .define("", "int", "Object")
        .construct(to_int)
        .call(to_int)
        .method("toString", to_string)
        .method("valueOf", value_of)
        .method("toFixed", to_fixed)
        .method("toExponential", to_exponential)
        .method("toPrecision", to_precision)
        .proto("toLocaleString", to_string)
        .constant("MAX_VALUE", i32::MAX)
        .constant("MIN_VALUE", i32::MIN)
        .build();
    vm.core.uint = vm
        .define("", "uint", "Object")
        .construct(to_uint)
        .call(to_uint)
        .method("toString", to_string)
        .method("valueOf", value_of)
        .method("toFixed", to_fixed)
        .method("toExponential", to_exponential)
        .method("toPrecision", to_precision)
        .proto("toLocaleString", to_string)
        .constant("MAX_VALUE", u32::MAX)
        .constant("MIN_VALUE", 0u32)
        .build();
    use std::f64::consts;
    vm.define("", "Math", "Object")
        .constant("E", consts::E)
        .constant("LN10", consts::LN_10)
        .constant("LN2", consts::LN_2)
        .constant("LOG10E", consts::LOG10_E)
        .constant("LOG2E", consts::LOG2_E)
        .constant("PI", consts::PI)
        .constant("SQRT1_2", consts::FRAC_1_SQRT_2)
        .constant("SQRT2", consts::SQRT_2)
        .static_method("abs", |vm, _, a| one(vm, a, f64::abs))
        .static_method("acos", |vm, _, a| one(vm, a, f64::acos))
        .static_method("asin", |vm, _, a| one(vm, a, f64::asin))
        .static_method("atan", |vm, _, a| one(vm, a, f64::atan))
        .static_method("ceil", |vm, _, a| one(vm, a, f64::ceil))
        .static_method("cos", |vm, _, a| one(vm, a, f64::cos))
        .static_method("exp", |vm, _, a| one(vm, a, f64::exp))
        .static_method("floor", |vm, _, a| one(vm, a, f64::floor))
        .static_method("log", |vm, _, a| one(vm, a, f64::ln))
        .static_method("round", |vm, _, a| one(vm, a, |n| (n + 0.5).floor()))
        .static_method("sin", |vm, _, a| one(vm, a, f64::sin))
        .static_method("sqrt", |vm, _, a| one(vm, a, f64::sqrt))
        .static_method("tan", |vm, _, a| one(vm, a, f64::tan))
        .static_method("atan2", |vm, _, a| {
            let y = number_arg(vm, a, 0, f64::NAN)?;
            Ok(y.atan2(number_arg(vm, a, 1, f64::NAN)?).into())
        })
        .static_method("pow", |vm, _, a| {
            let base = number_arg(vm, a, 0, f64::NAN)?;
            let power = number_arg(vm, a, 1, f64::NAN)?;
            // Unlike C, ECMAScript has no answer for 1 to the infinity.
            let undefined = power.is_nan() || (base.abs() == 1.0 && power.is_infinite());
            Ok(if undefined { f64::NAN } else { base.powf(power) }.into())
        })
        .static_method("max", |vm, _, a| {
            let mut best = f64::NEG_INFINITY;
            for value in a {
                let n = vm.to_number(value)?;
                if n.is_nan() || best.is_nan() {
                    best = f64::NAN;
                } else if n > best || (n == 0.0 && best == 0.0 && !n.is_sign_negative()) {
                    best = n;
                }
            }
            Ok(best.into())
        })
        .static_method("min", |vm, _, a| {
            let mut best = f64::INFINITY;
            for value in a {
                let n = vm.to_number(value)?;
                if n.is_nan() || best.is_nan() {
                    best = f64::NAN;
                } else if n < best || (n == 0.0 && best == 0.0 && n.is_sign_negative()) {
                    best = n;
                }
            }
            Ok(best.into())
        })
        .static_method("random", |vm, _, _| Ok(random(vm).into()))
        .build();
}

pub fn random(vm: &mut Vm) -> f64 {
    vm.random ^= vm.random << 13;
    vm.random ^= vm.random >> 7;
    vm.random ^= vm.random << 17;
    (vm.random >> 11) as f64 / (1u64 << 53) as f64
}

fn one(vm: &mut Vm, args: &[Value], f: fn(f64) -> f64) -> Res<Value> {
    Ok(f(number_arg(vm, args, 0, f64::NAN)?).into())
}

fn to_number(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(number_arg(vm, args, 0, 0.0)?.into())
}

fn to_int(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(wrap_i32(number_arg(vm, args, 0, 0.0)?).into())
}

fn to_uint(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok((wrap_i32(number_arg(vm, args, 0, 0.0)?) as u32).into())
}

fn own(vm: &mut Vm, this: &Value) -> Res<f64> {
    if this.is_number() { vm.to_number(this) } else { Ok(0.0) }
}

fn value_of(vm: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    if this.is_number() { Ok(this.clone()) } else { Ok(own(vm, this)?.into()) }
}

fn to_string(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let n = own(vm, this)?;
    let radix = super::int_arg(vm, args, 0, 10)?;
    if !(2..=36).contains(&radix) {
        let message = format!("The radix argument must be between 2 and 36; got {radix}.");
        return Err(vm.error("RangeError", 1003, &message));
    }
    if radix == 10 || !n.is_finite() {
        return Ok(number_to_string(n).into());
    }
    let radix = radix as f64;
    let digit = |d: f64| char::from_digit(d as u32, 36).unwrap_or('0');
    let mut whole = n.abs().trunc();
    let mut out = Vec::new();
    while whole >= 1.0 {
        out.push(digit(whole % radix));
        whole = (whole / radix).trunc();
    }
    if out.is_empty() {
        out.push('0');
    }
    if n < 0.0 && n.trunc() != 0.0 {
        out.push('-');
    }
    Ok(out.into_iter().rev().collect::<String>().into())
}

fn digits(vm: &mut Vm, args: &[Value], default: i32, low: i32, high: i32) -> Res<usize> {
    let count = super::int_arg(vm, args, 0, default)?;
    if !(low..=high).contains(&count) {
        let message = "Number.toPrecision has a range of 1 to 21. Number.toFixed and Number.toExponential have a range of 0 to 20. Specified value is not within expected range.";
        return Err(vm.error("RangeError", 1002, message));
    }
    Ok(count as usize)
}

fn to_fixed(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let n = own(vm, this)?;
    let count = digits(vm, args, 0, 0, 20)?;
    if !n.is_finite() || n.abs() >= 1e21 {
        return Ok(number_to_string(n).into());
    }
    Ok(round_half_up(n, count).into())
}

/// Rust rounds exact halves to even, Flash rounds them away from zero.
fn round_half_up(n: f64, count: usize) -> String {
    let scale = 10f64.powi(count as i32);
    let scaled = n * scale;
    if scaled.abs() < 1e15 && scaled.fract().abs() == 0.5 {
        return format!("{:.count$}", (scaled + scaled.signum() * 0.5).trunc() / scale);
    }
    format!("{n:.count$}")
}

fn exponent_text(text: &str) -> String {
    match text.split_once('e') {
        Some((mantissa, power)) if !power.starts_with('-') => format!("{mantissa}e+{power}"),
        _ => text.to_owned(),
    }
}

fn to_exponential(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let n = own(vm, this)?;
    let count = digits(vm, args, 0, 0, 20)?;
    if !n.is_finite() {
        return Ok(number_to_string(n).into());
    }
    Ok(exponent_text(&format!("{n:.count$e}")).into())
}

fn to_precision(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let n = own(vm, this)?;
    if args.is_empty() {
        return Ok(number_to_string(n).into());
    }
    let count = digits(vm, args, 1, 1, 21)?;
    if !n.is_finite() {
        return Ok(number_to_string(n).into());
    }
    let text = format!("{n:.*e}", count - 1);
    let power: i32 = text.split_once('e').and_then(|(_, p)| p.parse().ok()).unwrap_or(0);
    if power < -6 || power >= count as i32 {
        return Ok(exponent_text(&text).into());
    }
    Ok(format!("{n:.*}", (count as i32 - 1 - power).max(0) as usize).into())
}

pub fn is_nan(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(vm.to_number(&arg(args, 0))?.is_nan().into())
}

pub fn is_finite(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(vm.to_number(&arg(args, 0))?.is_finite().into())
}

pub fn parse_int(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text: Str = match args.first() {
        Some(value) => vm.to_str(value)?,
        None => return Ok(f64::NAN.into()),
    };
    let mut radix = super::int_arg(vm, args, 1, 0)?;
    let text = text.trim_start_matches(is_space);
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    let text = match hex {
        Some(rest) if radix == 0 || radix == 16 => {
            radix = 16;
            rest
        }
        _ => text,
    };
    if radix == 0 {
        radix = 10;
    }
    if !(2..=36).contains(&radix) {
        return Ok(f64::NAN.into());
    }
    let end = text.find(|c: char| !c.is_digit(radix as u32)).unwrap_or(text.len());
    if end == 0 {
        return Ok(f64::NAN.into());
    }
    let digits = &text[..end];
    let value = if radix == 10 {
        digits.parse().unwrap_or(f64::NAN)
    } else {
        digits
            .chars()
            .fold(0.0, |n, c| n * radix as f64 + c.to_digit(radix as u32).unwrap_or(0) as f64)
    };
    Ok((sign * value).into())
}

pub fn parse_float(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(&arg(args, 0))?;
    let text = text.trim_start_matches(is_space);
    let bytes = text.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    if text[end..].starts_with("Infinity") {
        let sign = if bytes[0] == b'-' { -1.0 } else { 1.0 };
        return Ok((sign * f64::INFINITY).into());
    }
    let skip = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        at
    };
    let start = end;
    end = skip(end);
    let mut count = end - start;
    if bytes.get(end) == Some(&b'.') {
        let after = skip(end + 1);
        count += after - end - 1;
        end = after;
    }
    if count == 0 {
        return Ok(f64::NAN.into());
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'-' | b'+')));
        let after = skip(end + 1 + sign);
        if after > end + 1 + sign {
            end = after;
        }
    }
    Ok(text[..end].parse().unwrap_or(f64::NAN).into())
}
