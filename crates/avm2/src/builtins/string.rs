//! String and the functions that encode text for URLs.

use super::{arg, number_arg, relative, text_arg};
use crate::value::{Str, Value};
use crate::vm::{Native, Res, Vm};

pub fn register(vm: &mut Vm) {
    vm.core.string = vm
        .define("", "String", "Object")
        .construct(to_string)
        .call(to_string)
        .getter("length", |vm, this, _| Ok((vm.to_str(this)?.units() as i32).into()))
        .method("charAt", char_at)
        .method("charCodeAt", char_code_at)
        .method("concat", concat)
        .method("indexOf", index_of)
        .method("lastIndexOf", last_index_of)
        .method("localeCompare", locale_compare)
        .method("match", super::regexp::string_match)
        .method("replace", super::regexp::string_replace)
        .method("search", super::regexp::string_search)
        .method("split", super::regexp::string_split)
        .method("slice", slice)
        .method("substr", substr)
        .method("substring", substring)
        .method("toLowerCase", |vm, this, _| Ok(vm.to_str(this)?.to_lowercase().into()))
        .method("toUpperCase", |vm, this, _| Ok(vm.to_str(this)?.to_uppercase().into()))
        .method("toLocaleLowerCase", |vm, this, _| Ok(vm.to_str(this)?.to_lowercase().into()))
        .method("toLocaleUpperCase", |vm, this, _| Ok(vm.to_str(this)?.to_uppercase().into()))
        .method("toString", own)
        .method("valueOf", own)
        .static_method("fromCharCode", from_char_code)
        .build();
}

fn to_string(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    match args.first() {
        Some(value) => Ok(vm.to_str(value)?.into()),
        None => Ok(Value::str("")),
    }
}

fn own(_: &mut Vm, this: &Value, _: &[Value]) -> Res<Value> {
    // Called on String.prototype itself, there is no text.
    Ok(if this.object().is_some() { Value::str("") } else { this.clone() })
}

fn char_at(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let index = number_arg(vm, args, 0, 0.0)?;
    if index < 0.0 {
        return Ok(Value::str(""));
    }
    let index = index as usize;
    Ok(text.slice(index, index.saturating_add(1)).into())
}

fn char_code_at(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let index = number_arg(vm, args, 0, 0.0)?;
    let unit = if index < 0.0 { None } else { text.unit(index as usize) };
    Ok(unit.map_or(Value::Number(f64::NAN), |u| Value::Uint(u as u32)))
}

fn concat(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let mut out = vm.to_str(this)?.to_string();
    for value in args {
        out.push_str(&vm.to_str(value)?);
    }
    Ok(out.into())
}

fn index_of(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let find = text_arg(vm, args, 0)?;
    let from = number_arg(vm, args, 1, 0.0)?.max(0.0) as usize;
    let start = text.byte_at(from.min(text.units()));
    let found = text[start..].find(&*find).map(|at| text.units_before(start + at) as i32);
    Ok(found.unwrap_or(-1).into())
}

fn last_index_of(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let find = text_arg(vm, args, 0)?;
    let from = number_arg(vm, args, 1, f64::INFINITY)?;
    if from < 0.0 {
        return Ok((-1).into());
    }
    let from = if from.is_nan() { usize::MAX } else { from as usize };
    let end = text.byte_at(from.min(text.units())).saturating_add(find.len()).min(text.len());
    let end = (end..=text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
    let found = text[..end].rfind(&*find).map(|at| text.units_before(at) as i32);
    Ok(found.unwrap_or(-1).into())
}

fn locale_compare(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let (a, b) = (vm.to_str(this)?, text_arg(vm, args, 0)?);
    let (mut x, mut y) = (a.encode_utf16(), b.encode_utf16());
    loop {
        match (x.next(), y.next()) {
            (Some(p), Some(q)) if p != q => return Ok((p as i32 - q as i32).into()),
            (Some(_), Some(_)) => {}
            _ => return Ok((a.units() as i32 - b.units() as i32).into()),
        }
    }
}

fn slice(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let length = text.units();
    let from = relative(number_arg(vm, args, 0, 0.0)?, length);
    let to = relative(number_arg(vm, args, 1, f64::INFINITY)?, length);
    Ok(text.slice(from, to).into())
}

fn substr(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let length = text.units();
    let from = relative(number_arg(vm, args, 0, 0.0)?, length);
    let count = number_arg(vm, args, 1, f64::INFINITY)?;
    // A negative count is measured from the end of the text.
    let to = if count < 0.0 { relative(count, length) } else { relative(from as f64 + count, length) };
    Ok(text.slice(from, to).into())
}

fn substring(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let length = text.units();
    let from = relative(number_arg(vm, args, 0, 0.0)?.max(0.0), length);
    let to = relative(number_arg(vm, args, 1, f64::INFINITY)?.max(0.0), length);
    Ok(text.slice(from.min(to), from.max(to)).into())
}

fn from_char_code(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let mut units = Vec::new();
    for value in args {
        units.push(vm.to_i32(value)? as u16);
    }
    Ok(String::from_utf16_lossy(&units).into())
}

/// Text of a value, or `None` for a regular expression.
pub fn plain_text(vm: &mut Vm, value: &Value) -> Res<Option<Str>> {
    if let Value::Object(o) = value
        && matches!(vm.get(*o).native, Native::RegExp(_))
    {
        return Ok(None);
    }
    vm.to_str(value).map(Some)
}

pub fn escape(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(&arg(args, 0))?;
    let mut out = String::new();
    for unit in text.encode_utf16() {
        match unit {
            0..0x80 if (unit as u8).is_ascii_alphanumeric() || b"@-_.*+/".contains(&(unit as u8)) => {
                out.push(unit as u8 as char);
            }
            0..0x100 => out.push_str(&format!("%{unit:02X}")),
            _ => out.push_str(&format!("%u{unit:04X}")),
        }
    }
    Ok(out.into())
}

pub fn unescape(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(&arg(args, 0))?;
    let units: Vec<u16> = text.encode_utf16().collect();
    let hex = |from: usize, count: usize| {
        units.get(from..from + count)?.iter().try_fold(0u16, |n, u| {
            let digit = char::from_u32(*u as u32)?.to_digit(16)?;
            Some(n << 4 | digit as u16)
        })
    };
    let (mut out, mut at) = (Vec::new(), 0);
    while at < units.len() {
        let long = units[at] == b'%' as u16 && units.get(at + 1) == Some(&(b'u' as u16));
        let (value, size) = match units[at] {
            0x25 if long => (hex(at + 2, 4), 6),
            0x25 => (hex(at + 1, 2), 3),
            _ => (None, 1),
        };
        out.push(value.unwrap_or(units[at]));
        at += if value.is_some() { size } else { 1 };
    }
    Ok(String::from_utf16_lossy(&out).into())
}

const RESERVED: &[u8] = b";/?:@&=+$,#";

fn encode(text: &str, keep: &[u8]) -> Value {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) || keep.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out.into()
}

pub fn encode_uri(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(encode(&vm.to_str(&arg(args, 0))?, RESERVED))
}

pub fn encode_uri_component(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    Ok(encode(&vm.to_str(&arg(args, 0))?, b""))
}

fn decode(vm: &mut Vm, text: &str, keep: &[u8], name: &str) -> Res<Value> {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        if bytes[at] != b'%' {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        let hex = bytes.get(at + 1..at + 3).and_then(|h| std::str::from_utf8(h).ok());
        let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) else {
            return Err(bad_uri(vm, name));
        };
        if keep.contains(&byte) {
            out.extend_from_slice(&bytes[at..at + 3]);
        } else {
            out.push(byte);
        }
        at += 3;
    }
    match String::from_utf8(out) {
        Ok(text) => Ok(text.into()),
        Err(_) => Err(bad_uri(vm, name)),
    }
}

fn bad_uri(vm: &mut Vm, name: &str) -> crate::vm::Throw {
    vm.error("URIError", 1052, &format!("Invalid URI passed to {name} function."))
}

pub fn decode_uri(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(&arg(args, 0))?;
    decode(vm, &text, RESERVED, "decodeURI")
}

pub fn decode_uri_component(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(&arg(args, 0))?;
    decode(vm, &text, b"", "decodeURIComponent")
}
