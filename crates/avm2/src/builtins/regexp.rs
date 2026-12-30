//! RegExp, and the String methods that accept one.

use super::string::plain_text;
use super::{arg, key, number_arg, text_arg};
use crate::value::{Str, Value};
use crate::vm::{Native, Regex, Res, Vm};

pub fn register(vm: &mut Vm) {
    vm.define("", "RegExp", "Object")
        .dynamic()
        .alloc(|| {
            Native::RegExp(Box::new(Regex {
                source: Str::new(""),
                flags: String::new(),
                program: None,
                last_index: 0,
            }))
        })
        .init(init)
        .call(|vm, class, args| {
            if vm.is_native(&arg(args, 0), "RegExp") && args.len() < 2 {
                return Ok(arg(args, 0));
            }
            match vm.class_id(class) {
                Some(class) => vm.construct(class, args),
                None => Ok(Value::Null),
            }
        })
        .getter("source", |vm, this, _| {
            Ok(regex(vm, this).map_or(Value::Null, |r| Value::Str(r.source.clone())))
        })
        .getter("global", |vm, this, _| Ok(has_flag(vm, this, 'g').into()))
        .getter("ignoreCase", |vm, this, _| Ok(has_flag(vm, this, 'i').into()))
        .getter("multiline", |vm, this, _| Ok(has_flag(vm, this, 'm').into()))
        .getter("dotall", |vm, this, _| Ok(has_flag(vm, this, 's').into()))
        .getter("extended", |vm, this, _| Ok(has_flag(vm, this, 'x').into()))
        .accessor(
            "lastIndex",
            |vm, this, _| Ok((regex(vm, this).map_or(0, |r| r.last_index) as i32).into()),
            |vm, this, args| {
                let index = number_arg(vm, args, 0, 0.0)?.max(0.0) as usize;
                set_last_index(vm, this, index);
                Ok(Value::Undefined)
            },
        )
        .method("exec", exec)
        .method("test", |vm, this, args| Ok((!exec(vm, this, args)?.is_nothing()).into()))
        .proto("toString", |vm, this, _| {
            Ok(match regex(vm, this) {
                Some(r) => Value::from(format!("/{}/{}", &*r.source, r.flags)),
                None => Value::str("//"),
            })
        })
        .build();
}

fn regex<'a>(vm: &'a Vm, value: &Value) -> Option<&'a Regex> {
    match &vm.get(value.object()?).native {
        Native::RegExp(regex) => Some(regex),
        _ => None,
    }
}

fn has_flag(vm: &Vm, value: &Value, flag: char) -> bool {
    regex(vm, value).is_some_and(|r| r.flags.contains(flag))
}

fn set_last_index(vm: &mut Vm, value: &Value, index: usize) {
    if let Value::Object(o) = value
        && let Native::RegExp(regex) = &mut vm.get_mut(*o).native
    {
        regex.last_index = index;
    }
}

fn init(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let (source, flags) = if let Some(old) = args.first().and_then(|a| regex(vm, a)) {
        let copy = (old.source.clone(), old.flags.clone());
        if args.len() > 1 && !args[1].is_nothing() {
            return Err(vm.type_error(
                1100,
                "Cannot supply flags when constructing one RegExp from another.",
            ));
        }
        copy
    } else {
        let source = if args.is_empty() { Str::new("") } else { text_arg(vm, args, 0)? };
        let flags = match args.get(1) {
            Some(value) if !value.is_nothing() => vm.to_str(value)?.to_string(),
            _ => String::new(),
        };
        (source, "gimsx".chars().filter(|c| flags.contains(*c)).collect())
    };
    let pattern = if flags.contains('x') { strip_comments(&source) } else { source.to_string() };
    let pattern = strip_notes(&pattern);
    // Python style groups are allowed in Flash.
    let pattern = pattern.replace("(?P<", "(?<");
    let options: String = flags.chars().filter(|c| "ims".contains(*c)).collect();
    let program = regress::Regex::with_flags(&pattern, options.as_str()).ok();
    if let Value::Object(o) = this {
        vm.get_mut(*o).native =
            Native::RegExp(Box::new(Regex { source, flags, program, last_index: 0 }));
    }
    Ok(Value::Undefined)
}

/// Takes out `(?#...)`.
fn strip_notes(source: &str) -> String {
    let (mut out, mut rest) = (String::new(), source);
    while let Some(at) = rest.find("(?#") {
        out.push_str(&rest[..at]);
        rest = rest[at..].split_once(')').map_or("", |(_, after)| after);
    }
    out + rest
}

/// The `x` flag ignores spaces and `#` comments in the pattern.
fn strip_comments(source: &str) -> String {
    let (mut out, mut chars, mut in_set) = (String::new(), source.chars(), false);
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            '[' => in_set = true,
            ']' => in_set = false,
            '#' if !in_set && !out.ends_with("(?") => {
                chars.by_ref().find(|c| *c == '\n');
                continue;
            }
            c if c.is_whitespace() && !in_set => continue,
            _ => {}
        }
        out.push(c);
    }
    out
}

struct Match {
    start: usize,
    end: usize,
    groups: Vec<Option<(usize, usize)>>,
    names: Vec<(String, Option<(usize, usize)>)>,
}

fn find(vm: &Vm, value: &Value, text: &str, from: usize) -> Option<Match> {
    let program = regex(vm, value)?.program.as_ref()?;
    let found = program.find_from(text, from).next()?;
    let range = |r: Option<std::ops::Range<usize>>| r.map(|r| (r.start, r.end));
    Some(Match {
        start: found.start(),
        end: found.end(),
        groups: found.captures.iter().cloned().map(range).collect(),
        names: found.named_groups().map(|(n, r)| (n.to_owned(), range(r))).collect(),
    })
}

/// Next place to search after a match, moving on if the match was empty.
fn after(text: &str, found: &Match) -> usize {
    if found.end > found.start {
        return found.end;
    }
    let step = text[found.end..].chars().next().map_or(1, char::len_utf8);
    found.end + step
}

fn result(vm: &mut Vm, text: &Str, found: &Match) -> Value {
    let part = |r: &Option<(usize, usize)>| match r {
        Some((from, to)) => Value::str(&text[*from..*to]),
        None => Value::Undefined,
    };
    let mut items = vec![Value::str(&text[found.start..found.end])];
    items.extend(found.groups.iter().map(part));
    let array = vm.new_array(items);
    if let Value::Object(o) = &array {
        let table = vm.get_mut(*o).table_mut();
        table.set(key("input"), Value::Str(text.clone()));
        table.set(key("index"), Value::Int(text.units_before(found.start) as i32));
        for (name, range) in &found.names {
            table.set(key(name), part(range));
        }
    }
    array
}

fn exec(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = if args.is_empty() { Str::new("") } else { text_arg(vm, args, 0)? };
    let global = has_flag(vm, this, 'g');
    let from = if global { regex(vm, this).map_or(0, |r| r.last_index) } else { 0 };
    let found = if from > text.units() { None } else { find(vm, this, &text, text.byte_at(from)) };
    let Some(found) = found else {
        if global {
            set_last_index(vm, this, 0);
        }
        return Ok(Value::Null);
    };
    if global {
        let mut next = text.units_before(found.end);
        if found.start == found.end {
            next += 1;
        }
        set_last_index(vm, this, next);
    }
    Ok(result(vm, &text, &found))
}

pub fn string_match(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let mut pattern = arg(args, 0);
    if regex(vm, &pattern).is_none() {
        let source = Value::Str(vm.to_str(&pattern)?);
        let class = vm.native_class("RegExp");
        pattern = vm.construct(class, &[source])?;
    }
    if !has_flag(vm, &pattern, 'g') {
        return Ok(match find(vm, &pattern, &text, 0) {
            Some(found) => result(vm, &text, &found),
            None => Value::Null,
        });
    }
    let (mut items, mut at) = (Vec::new(), 0);
    while at <= text.len()
        && let Some(found) = find(vm, &pattern, &text, at)
    {
        items.push(Value::str(&text[found.start..found.end]));
        at = after(&text, &found);
    }
    set_last_index(vm, &pattern, 0);
    Ok(vm.new_array(items))
}

pub fn string_search(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let pattern = arg(args, 0);
    let found = match plain_text(vm, &pattern)? {
        Some(plain) => text.find(&*plain),
        None => find(vm, &pattern, &text, 0).map(|m| m.start),
    };
    Ok(found.map_or(-1, |at| text.units_before(at) as i32).into())
}

pub fn string_replace(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let pattern = arg(args, 0);
    let mut matches = Vec::new();
    match plain_text(vm, &pattern)? {
        Some(plain) => {
            if let Some(start) = text.find(&*plain) {
                let end = start + plain.len();
                matches.push(Match { start, end, groups: Vec::new(), names: Vec::new() });
            }
        }
        None => {
            let global = has_flag(vm, &pattern, 'g');
            let mut at = 0;
            while at <= text.len()
                && let Some(found) = find(vm, &pattern, &text, at)
            {
                at = after(&text, &found);
                matches.push(found);
                if !global {
                    break;
                }
            }
        }
    }
    let replacement = arg(args, 1);
    let template = if vm.is_callable(&replacement) { None } else { Some(vm.to_str(&replacement)?) };
    let (mut out, mut last) = (String::new(), 0);
    for found in &matches {
        out.push_str(&text[last..found.start]);
        last = found.end;
        match &template {
            Some(template) => expand(&mut out, template, &text, found),
            None => {
                let mut values = vec![Value::str(&text[found.start..found.end])];
                values.extend(found.groups.iter().map(|g| match g {
                    Some((from, to)) => Value::str(&text[*from..*to]),
                    None => Value::Undefined,
                }));
                values.push(Value::Int(text.units_before(found.start) as i32));
                values.push(Value::Str(text.clone()));
                let value = vm.call_value(&replacement, &Value::Null, &values)?;
                out.push_str(&vm.to_str(&value)?);
            }
        }
        if out.len() > crate::interp::MAX_TEXT {
            return Err(vm.error("Error", 1000, "The system is out of memory."));
        }
    }
    out.push_str(&text[last..]);
    Ok(out.into())
}

/// Fills in `$1`, `$&` and similar.
fn expand(out: &mut String, template: &str, text: &str, found: &Match) {
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let bytes = rest.as_bytes();
        let used = match bytes.first() {
            Some(b'$') => {
                out.push('$');
                1
            }
            Some(b'&') => {
                out.push_str(&text[found.start..found.end]);
                1
            }
            Some(b'`') => {
                out.push_str(&text[..found.start]);
                1
            }
            Some(b'\'') => {
                out.push_str(&text[found.end..]);
                1
            }
            Some(b'0'..=b'9') => {
                let group = |count: usize| {
                    let digits = rest.get(..count)?;
                    let number: usize = digits.parse().ok()?;
                    found.groups.get(number.checked_sub(1)?).map(|g| (count, *g))
                };
                match group(2).or_else(|| group(1)) {
                    Some((count, range)) => {
                        if let Some((from, to)) = range {
                            out.push_str(&text[from..to]);
                        }
                        count
                    }
                    None => {
                        out.push('$');
                        0
                    }
                }
            }
            _ => {
                out.push('$');
                0
            }
        };
        rest = &rest[used..];
    }
    out.push_str(rest);
}

pub fn string_split(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = vm.to_str(this)?;
    let limit = match args.get(1) {
        Some(value) if !matches!(value, Value::Undefined) => vm.to_i32(value)? as u32 as usize,
        _ => usize::MAX,
    };
    let pattern = arg(args, 0);
    let mut items = Vec::new();
    if matches!(pattern, Value::Undefined) {
        items.push(Value::Str(text));
        return Ok(vm.new_array(items));
    }
    match plain_text(vm, &pattern)? {
        Some(plain) if plain.is_empty() => {
            items.extend((0..text.units().min(limit)).map(|i| Value::Str(text.slice(i, i + 1))));
        }
        Some(plain) => items.extend(text.split(&*plain).take(limit).map(Value::str)),
        None => {
            let (mut last, mut at) = (0, 0);
            while at < text.len()
                && let Some(found) = find(vm, &pattern, &text, at)
            {
                at = after(&text, &found);
                if found.end == found.start && (found.end == last || found.end >= text.len()) {
                    continue;
                }
                items.push(Value::str(&text[last..found.start]));
                items.extend(found.groups.iter().map(|g| match g {
                    Some((from, to)) => Value::str(&text[*from..*to]),
                    None => Value::Undefined,
                }));
                last = found.end;
            }
            items.push(Value::str(&text[last..]));
            items.truncate(limit);
        }
    }
    Ok(vm.new_array(items))
}
