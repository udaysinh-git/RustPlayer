//! JSON.

use super::{arg, text_arg};
use crate::value::{Key, Str, Value, number_to_string};
use crate::vm::{Native, PropName, Res, Throw, Vm};

const MAX_NESTING: usize = 200;

pub fn register(vm: &mut Vm) {
    vm.define("", "JSON", "Object")
        .static_method("parse", parse)
        .static_method("stringify", stringify)
        .build();
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

fn bad(vm: &mut Vm) -> Throw {
    vm.error("SyntaxError", 1132, "Invalid JSON parse input.")
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<u8> {
        let bytes = self.text.as_bytes();
        while matches!(bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
        bytes.get(self.at).copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn value(&mut self, vm: &mut Vm) -> Res<Value> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(bad(vm));
        }
        let value = match self.peek() {
            Some(b'{') => {
                self.at += 1;
                let object = vm.new_object();
                let mut first = true;
                while !self.take(b'}') {
                    if !first && !self.take(b',') || self.peek() != Some(b'"') {
                        return Err(bad(vm));
                    }
                    first = false;
                    let key = self.string(vm)?;
                    if !self.take(b':') {
                        return Err(bad(vm));
                    }
                    let value = self.value(vm)?;
                    vm.get_mut(object).table_mut().set(Key::from_text(&key), value);
                }
                Value::Object(object)
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                while !self.take(b']') {
                    if !items.is_empty() && !self.take(b',') {
                        return Err(bad(vm));
                    }
                    items.push(self.value(vm)?);
                }
                vm.new_array(items)
            }
            Some(b'"') => Value::Str(self.string(vm)?),
            _ => {
                let rest = &self.text[self.at..];
                let word = [("true", Value::Bool(true)), ("false", Value::Bool(false)), ("null", Value::Null)];
                if let Some((word, value)) = word.into_iter().find(|(w, _)| rest.starts_with(w)) {
                    self.at += word.len();
                    value
                } else {
                    let end = rest
                        .find(|c: char| !c.is_ascii_digit() && !"+-.eE".contains(c))
                        .unwrap_or(rest.len());
                    let number = &rest[..end];
                    let digits = number.strip_prefix('-').unwrap_or(number);
                    let leading_zero = digits.len() > 1
                        && digits.starts_with('0')
                        && digits.as_bytes()[1].is_ascii_digit();
                    let valid = digits.starts_with(|c: char| c.is_ascii_digit()) && !leading_zero;
                    match number.parse::<f64>() {
                        Ok(n) if valid => {
                            self.at += end;
                            Value::Number(n)
                        }
                        _ => return Err(bad(vm)),
                    }
                }
            }
        };
        self.depth -= 1;
        Ok(value)
    }

    fn string(&mut self, vm: &mut Vm) -> Res<Str> {
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        let mut chars = self.text[self.at..].char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    self.at += at + 1;
                    return Ok(Str::from(String::from_utf16_lossy(&out)));
                }
                '\\' => {
                    let unit = match chars.next().map(|(_, c)| c) {
                        Some(c @ ('"' | '\\' | '/')) => c as u16,
                        Some('b') => 8,
                        Some('f') => 12,
                        Some('n') => 10,
                        Some('r') => 13,
                        Some('t') => 9,
                        Some('u') => {
                            let hex: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                            match u16::from_str_radix(&hex, 16) {
                                Ok(unit) if hex.len() == 4 => unit,
                                _ => return Err(bad(vm)),
                            }
                        }
                        _ => return Err(bad(vm)),
                    };
                    out.push(unit);
                }
                c if (c as u32) < 0x20 => return Err(bad(vm)),
                c => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
        Err(bad(vm))
    }
}

fn parse(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let text = text_arg(vm, args, 0)?;
    let mut parser = Parser { text: &text, at: 0, depth: 0 };
    let value = parser.value(vm)?;
    if parser.peek().is_some() {
        return Err(bad(vm));
    }
    let reviver = arg(args, 1);
    if vm.is_callable(&reviver) {
        let holder = vm.new_object();
        vm.get_mut(holder).table_mut().set(super::key(""), value);
        return revive(vm, &Value::Object(holder), Key::Str(Str::new("")), &reviver);
    }
    Ok(value)
}

fn revive(vm: &mut Vm, holder: &Value, key: Key, reviver: &Value) -> Res<Value> {
    let name = PropName::new(std::rc::Rc::new([crate::vm::PUBLIC]), key.clone());
    let value = vm.get_property(holder, &name)?;
    if value.object().is_some() {
        for key in keys(vm, &value)? {
            let name = PropName::new(std::rc::Rc::new([crate::vm::PUBLIC]), key.clone());
            match revive(vm, &value, key, reviver)? {
                Value::Undefined => drop(vm.delete_property(&value, &name)?),
                new => vm.set_property(&value, &name, new)?,
            }
        }
    }
    let text = vm.to_str(&key.to_value())?;
    vm.call_value(reviver, holder, &[Value::Str(text), value])
}

/// Names of everything a `for` loop would visit.
fn keys(vm: &mut Vm, value: &Value) -> Res<Vec<Key>> {
    let (mut keys, mut at) = (Vec::new(), 0);
    loop {
        at = vm.next_index(value, at)?;
        if at == 0 {
            return Ok(keys);
        }
        let name = vm.name_at(value, at)?;
        keys.push(vm.to_key(&name)?);
    }
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Writer {
    replacer: Value,
    only: Option<Vec<Str>>,
    indent: String,
    /// Objects being written, to find loops.
    open: Vec<crate::value::Obj>,
}

impl Writer {
    fn write(&mut self, vm: &mut Vm, holder: &Value, key: &Str, value: Value) -> Res<Option<String>> {
        let mut value = value;
        if value.object().is_some() {
            let name = PropName::public("toJSON");
            if vm.has_property(&value, &name)? {
                value = vm.call_property(&value, &name, &[Value::Str(key.clone())])?;
            }
        }
        if vm.is_callable(&self.replacer) {
            let replacer = self.replacer.clone();
            value = vm.call_value(&replacer, holder, &[Value::Str(key.clone()), value])?;
        }
        let object = match &value {
            Value::Undefined => return Ok(None),
            Value::Number(n) if !n.is_finite() => return Ok(Some("null".into())),
            Value::Number(n) => return Ok(Some(number_to_string(*n))),
            Value::Str(s) => return Ok(Some(quote(s))),
            Value::Object(o) => *o,
            _ => return Ok(Some(vm.to_str(&value)?.to_string())),
        };
        if matches!(vm.get(object).native, Native::Function(..)) {
            return Ok(None);
        }
        if self.open.contains(&object) || self.open.len() > MAX_NESTING {
            return Err(vm.type_error(1129, "Cyclic structure cannot be converted to JSON string."));
        }
        self.open.push(object);
        let list = super::array::items(vm, &value);
        let is_list = list.is_some();
        let mut parts = Vec::new();
        if let Some(items) = list {
            for (index, item) in items.into_iter().enumerate() {
                let text = self.write(vm, &value, &Str::from(index.to_string()), item)?;
                parts.push(text.unwrap_or_else(|| "null".into()));
            }
        } else {
            let mut names = public_members(vm, object);
            for key in keys(vm, &value)? {
                names.push(vm.to_str(&key.to_value())?);
            }
            if let Some(only) = &self.only {
                names = only.clone();
            }
            let colon = if self.indent.is_empty() { ":" } else { ": " };
            for name in names {
                let property = PropName::public(&name);
                if !vm.has_property(&value, &property)? {
                    continue;
                }
                let item = vm.get_property(&value, &property)?;
                if let Some(text) = self.write(vm, &value, &name, item)? {
                    parts.push(format!("{}{colon}{text}", quote(&name)));
                }
            }
        }
        self.open.pop();
        let (start, end) = if is_list { ('[', ']') } else { ('{', '}') };
        if parts.is_empty() || self.indent.is_empty() {
            return Ok(Some(format!("{start}{}{end}", parts.join(","))));
        }
        let outer = format!("\n{}", self.indent.repeat(self.open.len()));
        let inner = format!("{outer}{}", self.indent);
        Ok(Some(format!("{start}{inner}{}{outer}{end}", parts.join(&format!(",{inner}")))))
    }
}

/// Public variables and getters declared by the object's class.
fn public_members(vm: &Vm, object: crate::value::Obj) -> Vec<Str> {
    use crate::vm::{NONE, PUBLIC, Prop};
    let table = &vm.get(object).vt;
    let mut found: Vec<(u32, Str)> = Vec::new();
    for (name, list) in &table.props {
        for (ns, prop) in list {
            match prop {
                Prop::Slot(slot, _) if *ns == PUBLIC => found.push((*slot, name.clone())),
                Prop::Access(get, _) if *ns == PUBLIC && *get != NONE => {
                    found.push((0x1_0000 + get, name.clone()));
                }
                _ => {}
            }
        }
    }
    found.sort_by_key(|(order, _)| *order);
    found.into_iter().map(|(_, name)| name).collect()
}

fn stringify(vm: &mut Vm, _: &Value, args: &[Value]) -> Res<Value> {
    let replacer = arg(args, 1);
    let only = match super::array::items(vm, &replacer) {
        Some(items) => {
            let names: Res<Vec<Str>> = items.iter().map(|v| vm.to_str(v)).collect();
            Some(names?)
        }
        None if !replacer.is_nothing() && !vm.is_callable(&replacer) => {
            return Err(vm.type_error(
                1131,
                "Replacer argument to JSON stringifier must be an array or a two parameter function.",
            ));
        }
        None => None,
    };
    let indent = match arg(args, 2) {
        Value::Str(s) => s.slice(0, 10).to_string(),
        value if value.is_number() => " ".repeat(vm.to_i32(&value)?.clamp(0, 10) as usize),
        _ => String::new(),
    };
    let mut writer = Writer { replacer, only, indent, open: Vec::new() };
    let holder = vm.new_object();
    vm.get_mut(holder).table_mut().set(super::key(""), arg(args, 0));
    let text = writer.write(vm, &Value::Object(holder), &Str::new(""), arg(args, 0))?;
    Ok(text.map_or(Value::Null, Value::from))
}
